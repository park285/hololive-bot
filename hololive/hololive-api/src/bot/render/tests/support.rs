use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicI32, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;

use bytes::Bytes;
use hololive_render::{calendar, schedulecard};
use hololive_shared::contracts::alarm::CelebrationKind;
use hololive_shared::member::{CalendarEntry, Member};
use hololive_shared::valkey::Valkey;
use time::macros::{date, datetime};
use time::{Date, OffsetDateTime};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;

use crate::bot::render::cache::Limits;
use crate::bot::render::calendar::{Calendar, CalendarConfig};
use crate::bot::render::draw::{CalendarDraw, Drawing, RenderExecutor, ScheduleDraw};
use crate::bot::render::metrics::Metrics;
use crate::bot::render::photos::Photos;
use crate::bot::render::schedule::{Schedule, ScheduleConfig};
use crate::netguard::{self, Options, Policy, Redirects, Resolver};
use crate::scheduleposter::{Change, PublishedSchedule, Row, RowStatus, Week};

static NEXT_YEAR: AtomicI32 = AtomicI32::new(3000);
static NEXT_POSTER: AtomicI64 = AtomicI64::new(900_000);

pub(super) const PHOTO_HOST: &str = "photo.test";
pub(super) const SCHEDULE_CHANNEL: &str = "UCwithoutPosterVariants";
pub(super) const KYOKO_CHANNEL: &str = "UCSjQDxud2HkAO2DVD3lwxmw";
pub(super) const LATE23: &str = "23:00";
pub(super) const LATE25: &str = "25:00";
pub(super) const PNG_SIGNATURE: &[u8] = &[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
const PNG16: &str = "89504e470d0a1a0a0000000d49484452000000100000001008060000001ff3ff610000001a4944415478da63a8d8f2e13f259861d4805103460d182e06000052221b2e4c325de00000000049454e44ae426082";

pub(super) fn unique_year() -> i32 {
    NEXT_YEAR.fetch_add(1, Ordering::Relaxed)
}

pub(super) fn unique_poster() -> i64 {
    NEXT_POSTER.fetch_add(1, Ordering::Relaxed)
}

pub(super) fn png16() -> Vec<u8> {
    (0..PNG16.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&PNG16[i..i + 2], 16).expect("hex"))
        .collect()
}

pub(super) fn jpeg(size: usize, tag: u8) -> Vec<u8> {
    let mut data = vec![tag; size.max(4)];
    data[..3].copy_from_slice(&[0xff, 0xd8, 0xff]);
    data
}

pub(super) fn png_page(text: &str) -> Vec<u8> {
    [PNG_SIGNATURE, text.as_bytes()].concat()
}

pub(super) fn pages(size: usize, tag: u8) -> Vec<Bytes> {
    vec![Bytes::from(jpeg(size, tag))]
}

pub(super) fn member(id: i32, channel: &str, name: &str) -> Member {
    Member {
        id,
        channel_id: channel.to_owned(),
        name: name.to_owned(),
        ..Member::default()
    }
}

pub(super) fn entry(kind: CelebrationKind, day: i32, member: Member) -> CalendarEntry {
    let ordinal = if kind == CelebrationKind::Birthday {
        0
    } else {
        3
    };
    CalendarEntry {
        kind,
        member,
        day,
        ordinal,
    }
}

pub(super) fn birthday(name: &str, photo: String) -> Vec<CalendarEntry> {
    let mut m = member(1, "UCgen1", name);
    m.short_korean_name = name.to_owned();
    m.photo = photo;
    vec![entry(CelebrationKind::Birthday, 15, m)]
}

pub(super) fn fixture_photos(port: u16, timeout: Duration) -> Photos {
    resolving_photos(port, timeout, IpAddr::V4(Ipv4Addr::LOCALHOST))
}

pub(super) fn resolving_photos(port: u16, timeout: Duration, answer: IpAddr) -> Photos {
    let answers = HashMap::from([(PHOTO_HOST.to_owned(), vec![answer])]);
    let options = Options {
        policy: Policy {
            hosts: vec![PHOTO_HOST.to_owned()],
            ports: vec![port],
            resolver: Resolver::Static(answers),
            ..Policy::loopback()
        },
        redirects: Redirects::Follow(2),
        timeout,
        connect_timeout: timeout,
    };
    Photos::new(netguard::Client::new(options).expect("fixture client"))
}

pub(super) fn photos() -> Photos {
    fixture_photos(9, Duration::from_secs(5))
}

pub(super) async fn valkey() -> Valkey {
    Valkey::connect(&hololive_shared::testvalkey::service(
        hololive_shared::testvalkey::Service::Api,
        6,
    ))
    .await
    .expect("test valkey")
}

pub(super) struct Rig {
    pub(super) executor: RenderExecutor,
    pub(super) metrics: Arc<Metrics>,
    pub(super) store: Option<Valkey>,
    pub(super) photos: Photos,
}

impl Rig {
    pub(super) fn new(photos: Photos) -> Self {
        Self {
            executor: RenderExecutor::for_host(),
            metrics: Arc::new(Metrics::default()),
            store: None,
            photos,
        }
    }

    pub(super) async fn shared(photos: Photos) -> Self {
        Self {
            store: Some(valkey().await),
            ..Self::new(photos)
        }
    }

    pub(super) fn calendar(&self, draw: Arc<dyn CalendarDraw>) -> Calendar {
        let config = CalendarConfig {
            store: self.store.clone(),
            strings: None,
            photos: self.photos.clone(),
            metrics: Arc::clone(&self.metrics),
        };
        Calendar::with_draw(config, Drawing::new(draw, self.executor.clone()), |_| 0)
    }

    pub(super) fn schedule(&self, draw: Arc<dyn ScheduleDraw>, entries: usize) -> Schedule {
        self.schedule_with(draw, entries, |_| 0)
    }

    pub(super) fn schedule_with(
        &self,
        draw: Arc<dyn ScheduleDraw>,
        entries: usize,
        index: fn(usize) -> usize,
    ) -> Schedule {
        let config = ScheduleConfig {
            store: self.store.clone(),
            photos: self.photos.clone(),
            metrics: Arc::clone(&self.metrics),
        };
        let limits = Limits {
            entries,
            bytes: 64 << 20,
        };
        Schedule::with_draw(
            config,
            Drawing::new(draw, self.executor.clone()),
            index,
            limits,
        )
    }
}

#[derive(Default)]
pub(super) struct Gate {
    waiting: Mutex<Option<mpsc::Receiver<()>>>,
}

impl Gate {
    pub(super) fn closed() -> (Self, mpsc::Sender<()>) {
        let (tx, rx) = mpsc::channel();
        (
            Self {
                waiting: Mutex::new(Some(rx)),
            },
            tx,
        )
    }

    fn pass(&self) {
        let rx = self
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(rx) = rx {
            let _ = rx.recv();
        }
    }
}

#[derive(Default)]
pub(super) struct FakeCalendar {
    calls: AtomicUsize,
    gate: Gate,
    photos: Mutex<Vec<bool>>,
}

impl FakeCalendar {
    pub(super) fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    pub(super) fn photo_seen(&self) -> Vec<bool> {
        self.photos
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl CalendarDraw for FakeCalendar {
    fn draw(&self, page: &calendar::Page) -> Result<Vec<u8>, calendar::RenderError> {
        self.gate.pass();
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        let photo = page
            .entries
            .iter()
            .any(|e| e.member.as_ref().is_some_and(|m| m.photo.is_some()));
        self.photos
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(photo);
        Ok(jpeg(64, u8::try_from(n % 200).unwrap_or(0)))
    }
}

pub(super) type ScheduleReply = fn(
    usize,
    &schedulecard::Card,
    schedulecard::Template,
) -> Result<Vec<Vec<u8>>, schedulecard::RenderError>;

#[expect(
    clippy::unnecessary_wraps,
    reason = "matches the ScheduleReply signature"
)]
pub(super) fn extracted_page(
    _n: usize,
    card: &schedulecard::Card,
    _template: schedulecard::Template,
) -> Result<Vec<Vec<u8>>, schedulecard::RenderError> {
    Ok(vec![png_page(&card.extracted_at.to_string())])
}

pub(super) fn template_pages(template: schedulecard::Template) -> Vec<Vec<u8>> {
    let mut pages = vec![png_page(template.as_str())];
    if template == schedulecard::Template::Orbit {
        pages.push(png_page("두 번째"));
        pages.push(png_page("세 번째"));
    }
    pages
}

pub(super) struct FakeSchedule {
    calls: AtomicUsize,
    gate: Gate,
    cards: Mutex<Vec<schedulecard::Card>>,
    reply: ScheduleReply,
}

impl FakeSchedule {
    pub(super) fn new(reply: ScheduleReply) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            gate: Gate::default(),
            cards: Mutex::default(),
            reply,
        })
    }

    pub(super) fn gated(reply: ScheduleReply) -> (Arc<Self>, mpsc::Sender<()>) {
        let (gate, open) = Gate::closed();
        let fake = Self {
            calls: AtomicUsize::new(0),
            gate,
            cards: Mutex::default(),
            reply,
        };
        (Arc::new(fake), open)
    }

    pub(super) fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    pub(super) fn cards(&self) -> Vec<schedulecard::Card> {
        self.cards
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl ScheduleDraw for FakeSchedule {
    fn draw(
        &self,
        card: &schedulecard::Card,
        _format: schedulecard::Format,
        template: schedulecard::Template,
    ) -> Result<Vec<Vec<u8>>, schedulecard::RenderError> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        self.cards
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(card.clone());
        self.gate.pass();
        (self.reply)(n, card, template)
    }
}

pub(super) const fn november(day: u8) -> Date {
    match Date::from_calendar_date(2026, time::Month::November, day) {
        Ok(d) => d,
        Err(_) => date!(2026 - 11 - 01),
    }
}

pub(super) fn schedule_member() -> Member {
    Member {
        channel_id: SCHEDULE_CHANNEL.to_owned(),
        name: "Hakuto Kyoko".to_owned(),
        name_ko: "햐쿠토 쿄코".to_owned(),
        short_korean_name: "쿄코".to_owned(),
        ..Member::default()
    }
}

pub(super) fn kyoko_member() -> Member {
    Member {
        channel_id: KYOKO_CHANNEL.to_owned(),
        ..schedule_member()
    }
}

pub(super) struct RowSpec<'a> {
    pub(super) day: u8,
    pub(super) start: &'a str,
    pub(super) status: RowStatus,
    pub(super) title: &'a str,
}

pub(super) fn row(ordinal: i32, spec: &RowSpec<'_>) -> Row {
    let mut row = Row::new(november(spec.day), spec.status, "");
    row.ordinal = ordinal;
    spec.start.clone_into(&mut row.start);
    spec.title.clone_into(&mut row.title_ko);
    row
}

pub(super) fn published(
    poster_id: i64,
    extracted_at: OffsetDateTime,
    rows: Vec<Row>,
) -> PublishedSchedule {
    PublishedSchedule {
        poster_id,
        week: Week::new(november(9), november(15)).expect("week"),
        extracted_at,
        posted_at: extracted_at,
        rows_pending: false,
        rows_day_shift: 0,
        rows,
        changes: Vec::new(),
    }
}

pub(super) fn card_schedule(poster_id: i64) -> PublishedSchedule {
    let spec = |day, start, status, title| RowSpec {
        day,
        start,
        status,
        title,
    };
    let mut first = row(1, &spec(9, "21:00", RowStatus::Planned, "잡담"));
    LATE23.clone_into(&mut first.end);
    "JST".clone_into(&mut first.tz);
    first.with_ko = vec!["미코".to_owned()];
    "스튜디오".clone_into(&mut first.place_ko);
    first.tags_ko = vec!["멤버십 한정".to_owned()];
    "길어질 수 있음".clone_into(&mut first.note_ko);
    let rows = vec![
        first,
        row(2, &spec(10, LATE25, RowStatus::Tentative, "게임")),
        row(3, &spec(11, "", RowStatus::Off, "휴방")),
        row(4, &spec(12, "20:00", RowStatus::Cancelled, "노래")),
        row(5, &spec(20, "19:00", RowStatus::Planned, "다음 주 방송")),
    ];
    published(poster_id, datetime!(2026-11-09 03:04:05 UTC), rows)
}

pub(super) fn recorded(mut change: Change, at: OffsetDateTime) -> Change {
    change.posted_at = Some(at - time::Duration::minutes(1));
    change.recorded_at = Some(at);
    change
}

#[derive(Clone)]
pub(super) enum Reply {
    Png,
    Body(&'static str, Vec<u8>),
    Status(u16),
    Redirect(String),
    Hang,
    Slow(Duration),
}

pub(super) type Route = Arc<dyn Fn(&str) -> Reply + Send + Sync>;

#[derive(Default)]
pub(super) struct Traffic {
    pub(super) paths: Mutex<Vec<String>>,
    pub(super) user_agents: Mutex<Vec<String>>,
    in_flight: AtomicUsize,
    pub(super) max_in_flight: AtomicUsize,
    pub(super) hold: Option<Hold>,
}

#[derive(Clone)]
pub(super) struct Hold {
    pub(super) prefix: &'static str,
    pub(super) gate: Arc<Semaphore>,
}

impl Hold {
    pub(super) fn new(prefix: &'static str) -> Self {
        Self {
            prefix,
            gate: Arc::new(Semaphore::new(0)),
        }
    }

    pub(super) fn release(&self) {
        self.gate.add_permits(1 << 20);
    }
}

impl Traffic {
    pub(super) async fn wait_for(&self, count: usize) {
        while self.requests() < count {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    pub(super) fn requests(&self) -> usize {
        self.paths
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    pub(super) fn paths(&self) -> Vec<String> {
        self.paths
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(super) fn user_agents(&self) -> Vec<String> {
        self.user_agents
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

pub(super) struct PhotoServer {
    pub(super) port: u16,
    pub(super) traffic: Arc<Traffic>,
}

impl PhotoServer {
    pub(super) async fn start(route: Route) -> Self {
        Self::start_with(route, None).await
    }

    pub(super) async fn start_with(route: Route, hold: Option<Hold>) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let traffic = Arc::new(Traffic {
            hold,
            ..Traffic::default()
        });
        let shared = Arc::clone(&traffic);
        tokio::spawn(serve(listener, route, shared));
        Self { port, traffic }
    }

    pub(super) fn url(&self, path: &str) -> String {
        format!("http://{PHOTO_HOST}:{}{path}", self.port)
    }

    pub(super) fn photos(&self) -> Photos {
        fixture_photos(self.port, Duration::from_secs(5))
    }
}

async fn read_request(stream: &mut TcpStream) -> Option<(String, Option<String>)> {
    let mut head = Vec::new();
    let mut buf = [0_u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut buf).await {
            Ok(0) | Err(_) => return None,
            Ok(read) => head.extend_from_slice(&buf[..read]),
        }
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let path = head.split(' ').nth(1).map(str::to_owned)?;
    let ua = head.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("user-agent")
            .then(|| value.trim().to_owned())
    });
    Some((path, ua))
}

fn response(reply: Reply) -> Vec<u8> {
    let (status, headers, body) = match reply {
        Reply::Png | Reply::Slow(_) => (200, "Content-Type: image/png\r\n".to_owned(), png16()),
        Reply::Body(kind, body) => (200, format!("Content-Type: {kind}\r\n"), body),
        Reply::Status(code) => (code, String::new(), Vec::new()),
        Reply::Redirect(location) => (302, format!("Location: {location}\r\n"), Vec::new()),
        Reply::Hang => unreachable!("hang has no response"),
    };
    let head = format!(
        "HTTP/1.1 {status} X\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    [head.into_bytes(), body].concat()
}

async fn serve(listener: TcpListener, route: Route, traffic: Arc<Traffic>) {
    while let Ok((stream, _)) = listener.accept().await {
        let (route, traffic) = (Arc::clone(&route), Arc::clone(&traffic));
        tokio::spawn(async move { answer(stream, &route, &traffic).await });
    }
}

impl Traffic {
    async fn enter(&self, path: &str, user_agent: Option<String>) {
        self.paths
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(path.to_owned());
        if let Some(ua) = user_agent {
            self.user_agents
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(ua);
        }
        let current = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(current, Ordering::SeqCst);
        if let Some(hold) = self.hold.as_ref().filter(|h| path.starts_with(h.prefix)) {
            let _ = hold
                .gate
                .acquire()
                .await
                .map(tokio::sync::SemaphorePermit::forget);
        }
    }
}

async fn answer(mut stream: TcpStream, route: &Route, traffic: &Traffic) {
    let Some((path, ua)) = read_request(&mut stream).await else {
        return;
    };
    traffic.enter(&path, ua).await;
    let reply = route(&path);
    match &reply {
        Reply::Hang => std::future::pending::<()>().await,
        Reply::Slow(delay) => tokio::time::sleep(*delay).await,
        _ => {}
    }
    traffic.in_flight.fetch_sub(1, Ordering::SeqCst);
    let _ = stream.write_all(&response(reply)).await;
    let _ = stream.shutdown().await;
}

pub(super) fn always(reply: Reply) -> Route {
    Arc::new(move |_| reply.clone())
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & 0_u32.wrapping_sub(crc & 1));
        }
    }
    !crc
}

fn chunk(kind: &[u8], data: &[u8]) -> Vec<u8> {
    let len = u32::try_from(data.len()).expect("chunk size");
    let crc = crc32(&[kind, data].concat());
    [&len.to_be_bytes(), kind, data, &crc.to_be_bytes()].concat()
}

fn stored_zlib(raw: &[u8]) -> Vec<u8> {
    let (mut a, mut b) = (1_u32, 0_u32);
    for byte in raw {
        a = (a + u32::from(*byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    let mut out = vec![0x78, 0x01];
    let mut blocks = raw.chunks(65_535).peekable();
    while let Some(block) = blocks.next() {
        let len = u16::try_from(block.len()).expect("block");
        out.push(u8::from(blocks.peek().is_none()));
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(block);
    }
    out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    out
}

pub(super) fn uncompressed_png(width: u32, height: u32) -> Vec<u8> {
    let row = usize::try_from(width).expect("width") * 4;
    let raw: Vec<u8> = (0..height)
        .flat_map(|y| {
            std::iter::once(0)
                .chain((0..row).map(move |x| u8::try_from((x + y as usize) % 251).unwrap_or(0)))
        })
        .collect();
    let header = [
        &width.to_be_bytes()[..],
        &height.to_be_bytes(),
        &[8, 6, 0, 0, 0],
    ]
    .concat();
    [
        PNG_SIGNATURE.to_vec(),
        chunk(b"IHDR", &header),
        chunk(b"IDAT", &stored_zlib(&raw)),
        chunk(b"IEND", &[]),
    ]
    .concat()
}
