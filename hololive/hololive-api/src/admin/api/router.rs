use http::{Method, StatusCode};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Endpoint {
    Member(Member),
    Alarm(Alarm),
    Dispatch(Dispatch),
    Room(Room),
    Poster(Poster),
    Stats,
    LiveStreams,
    UpcomingStreams,
    Settings,
    UpdateSettings,
    XSession,
    SubmitXSession,
    RoomName,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Member {
    List,
    Calendar,
    Add,
    AddAlias,
    RemoveAlias,
    Graduation,
    ChannelId,
    Name,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Alarm {
    List,
    Page,
    Room,
    Delete(AlarmTarget),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AlarmTarget {
    Channel,
    Host,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Dispatch {
    Summary,
    Failures,
    Deliveries,
    Delivery,
    Actions,
    Requeue,
    Settle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Room {
    List,
    Joined,
    Add,
    Remove,
    Acl,
    Pauses,
    Resume,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Poster {
    CardTemplate,
    SetCardTemplate,
    Summary,
    Collect,
    Upload,
    Memo,
    SaveMemo,
    List,
    Get,
    Image,
    Changes,
    Revoke,
    Restore,
    Rows,
    RequestRows,
    PolishRow,
    PolishChange,
    Confirm,
    Week,
    Reject,
}

type Entry = (Method, &'static str, Endpoint);

const ROUTES: [Entry; 55] = [
    (
        Method::GET,
        "/api/holo/members",
        Endpoint::Member(Member::List),
    ),
    (
        Method::GET,
        "/api/holo/members/calendar",
        Endpoint::Member(Member::Calendar),
    ),
    (
        Method::POST,
        "/api/holo/members",
        Endpoint::Member(Member::Add),
    ),
    (
        Method::POST,
        "/api/holo/members/:id/aliases",
        Endpoint::Member(Member::AddAlias),
    ),
    (
        Method::DELETE,
        "/api/holo/members/:id/aliases",
        Endpoint::Member(Member::RemoveAlias),
    ),
    (
        Method::PATCH,
        "/api/holo/members/:id/graduation",
        Endpoint::Member(Member::Graduation),
    ),
    (
        Method::PATCH,
        "/api/holo/members/:id/channel",
        Endpoint::Member(Member::ChannelId),
    ),
    (
        Method::PATCH,
        "/api/holo/members/:id/name",
        Endpoint::Member(Member::Name),
    ),
    (
        Method::GET,
        "/api/holo/alarms",
        Endpoint::Alarm(Alarm::List),
    ),
    (
        Method::GET,
        "/api/holo/alarms/page",
        Endpoint::Alarm(Alarm::Page),
    ),
    (
        Method::GET,
        "/api/holo/alarms/room",
        Endpoint::Alarm(Alarm::Room),
    ),
    (
        Method::DELETE,
        "/api/holo/alarms",
        Endpoint::Alarm(Alarm::Delete(AlarmTarget::Channel)),
    ),
    (
        Method::DELETE,
        "/api/holo/alarms/host",
        Endpoint::Alarm(Alarm::Delete(AlarmTarget::Host)),
    ),
    (
        Method::GET,
        "/api/holo/dispatch/summary",
        Endpoint::Dispatch(Dispatch::Summary),
    ),
    (
        Method::GET,
        "/api/holo/dispatch/failures",
        Endpoint::Dispatch(Dispatch::Failures),
    ),
    (
        Method::GET,
        "/api/holo/dispatch/deliveries",
        Endpoint::Dispatch(Dispatch::Deliveries),
    ),
    (
        Method::GET,
        "/api/holo/dispatch/deliveries/:id",
        Endpoint::Dispatch(Dispatch::Delivery),
    ),
    (
        Method::GET,
        "/api/holo/dispatch/deliveries/:id/actions",
        Endpoint::Dispatch(Dispatch::Actions),
    ),
    (
        Method::POST,
        "/api/holo/dispatch/deliveries/:id/requeue",
        Endpoint::Dispatch(Dispatch::Requeue),
    ),
    (
        Method::POST,
        "/api/holo/dispatch/deliveries/:id/settle",
        Endpoint::Dispatch(Dispatch::Settle),
    ),
    (Method::GET, "/api/holo/rooms", Endpoint::Room(Room::List)),
    (
        Method::GET,
        "/api/holo/rooms/joined",
        Endpoint::Room(Room::Joined),
    ),
    (Method::POST, "/api/holo/rooms", Endpoint::Room(Room::Add)),
    (
        Method::DELETE,
        "/api/holo/rooms",
        Endpoint::Room(Room::Remove),
    ),
    (
        Method::POST,
        "/api/holo/rooms/acl",
        Endpoint::Room(Room::Acl),
    ),
    (
        Method::GET,
        "/api/holo/rooms/delivery-pauses",
        Endpoint::Room(Room::Pauses),
    ),
    (
        Method::DELETE,
        "/api/holo/rooms/delivery-pauses/:roomId",
        Endpoint::Room(Room::Resume),
    ),
    (Method::GET, "/api/holo/stats", Endpoint::Stats),
    (Method::GET, "/api/holo/streams/live", Endpoint::LiveStreams),
    (
        Method::GET,
        "/api/holo/streams/upcoming",
        Endpoint::UpcomingStreams,
    ),
    (Method::GET, "/api/holo/settings", Endpoint::Settings),
    (Method::POST, "/api/holo/settings", Endpoint::UpdateSettings),
    (
        Method::GET,
        "/api/holo/x-spaces/session",
        Endpoint::XSession,
    ),
    (
        Method::POST,
        "/api/holo/x-spaces/session",
        Endpoint::SubmitXSession,
    ),
    (Method::POST, "/api/holo/names/room", Endpoint::RoomName),
    (
        Method::GET,
        "/api/holo/members/:id/schedule-card-template",
        Endpoint::Poster(Poster::CardTemplate),
    ),
    (
        Method::PATCH,
        "/api/holo/members/:id/schedule-card-template",
        Endpoint::Poster(Poster::SetCardTemplate),
    ),
    (
        Method::GET,
        "/api/holo/schedule-posters/summary",
        Endpoint::Poster(Poster::Summary),
    ),
    (
        Method::POST,
        "/api/holo/schedule-posters/collect",
        Endpoint::Poster(Poster::Collect),
    ),
    (
        Method::POST,
        "/api/holo/schedule-posters/uploads",
        Endpoint::Poster(Poster::Upload),
    ),
    (
        Method::GET,
        "/api/holo/schedule-posters/memo",
        Endpoint::Poster(Poster::Memo),
    ),
    (
        Method::POST,
        "/api/holo/schedule-posters/memo",
        Endpoint::Poster(Poster::SaveMemo),
    ),
    (
        Method::GET,
        "/api/holo/schedule-posters",
        Endpoint::Poster(Poster::List),
    ),
    (
        Method::GET,
        "/api/holo/schedule-posters/:id",
        Endpoint::Poster(Poster::Get),
    ),
    (
        Method::GET,
        "/api/holo/schedule-posters/:id/image",
        Endpoint::Poster(Poster::Image),
    ),
    (
        Method::GET,
        "/api/holo/schedule-posters/:id/changes",
        Endpoint::Poster(Poster::Changes),
    ),
    (
        Method::POST,
        "/api/holo/schedule-posters/:id/changes/revoke",
        Endpoint::Poster(Poster::Revoke),
    ),
    (
        Method::POST,
        "/api/holo/schedule-posters/:id/changes/restore",
        Endpoint::Poster(Poster::Restore),
    ),
    (
        Method::GET,
        "/api/holo/schedule-posters/:id/rows",
        Endpoint::Poster(Poster::Rows),
    ),
    (
        Method::POST,
        "/api/holo/schedule-posters/:id/rows",
        Endpoint::Poster(Poster::RequestRows),
    ),
    (
        Method::POST,
        "/api/holo/schedule-posters/:id/rows/polish",
        Endpoint::Poster(Poster::PolishRow),
    ),
    (
        Method::POST,
        "/api/holo/schedule-posters/:id/changes/polish",
        Endpoint::Poster(Poster::PolishChange),
    ),
    (
        Method::POST,
        "/api/holo/schedule-posters/:id/confirm",
        Endpoint::Poster(Poster::Confirm),
    ),
    (
        Method::POST,
        "/api/holo/schedule-posters/:id/week",
        Endpoint::Poster(Poster::Week),
    ),
    (
        Method::POST,
        "/api/holo/schedule-posters/:id/reject",
        Endpoint::Poster(Poster::Reject),
    ),
];

const RUNTIME_ROUTES: [&str; 4] = ["/health", "/ready", "/internal/ready", "/metrics"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Matched {
    pub endpoint: Endpoint,
    pub param: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Resolution {
    Matched(Matched),
    Redirect { status: StatusCode, path: Vec<u8> },
    BadRequest,
    NotFound,
}

pub(super) fn resolve(method: &Method, raw_path: &str) -> Resolution {
    let Some(path) = decode(raw_path.as_bytes()) else {
        return Resolution::BadRequest;
    };
    if let Some(matched) = find(method, &path) {
        return Resolution::Matched(matched);
    }
    match path.strip_suffix(b"/") {
        Some(trimmed) if !trimmed.is_empty() && redirects(method, trimmed) => {
            let status = if method == Method::GET {
                StatusCode::MOVED_PERMANENTLY
            } else {
                StatusCode::TEMPORARY_REDIRECT
            };
            Resolution::Redirect {
                status,
                path: trimmed.to_vec(),
            }
        }
        _ => Resolution::NotFound,
    }
}

fn decode(raw: &[u8]) -> Option<Vec<u8>> {
    let mut decoded = Vec::with_capacity(raw.len());
    let mut bytes = raw.iter();
    while let Some(&byte) = bytes.next() {
        if byte != b'%' {
            decoded.push(byte);
            continue;
        }
        let high = bytes.next().and_then(|digit| hex(*digit))?;
        let low = bytes.next().and_then(|digit| hex(*digit))?;
        decoded.push(high << 4 | low);
    }
    Some(decoded)
}

const fn hex(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        b'A'..=b'F' => Some(digit - b'A' + 10),
        _ => None,
    }
}

fn find(method: &Method, path: &[u8]) -> Option<Matched> {
    ROUTES
        .iter()
        .filter(|(route_method, _, _)| route_method == method)
        .filter_map(|(_, pattern, endpoint)| {
            capture(pattern, path, false).map(|param| (*pattern, *endpoint, param))
        })
        .max_by(|(left, _, _), (right, _, _)| staticness(left).cmp(staticness(right)))
        .map(|(_, endpoint, param)| Matched {
            endpoint,
            param: String::from_utf8_lossy(param).into_owned(),
        })
}

fn staticness(pattern: &str) -> impl Iterator<Item = bool> + '_ {
    pattern.split('/').map(|segment| !segment.starts_with(':'))
}

fn capture<'a>(pattern: &str, path: &'a [u8], empty_tail: bool) -> Option<&'a [u8]> {
    let wanted: Vec<&str> = pattern.split('/').collect();
    let given: Vec<&[u8]> = path.split(|byte| *byte == b'/').collect();
    if wanted.len() != given.len() {
        return None;
    }
    let mut param: &[u8] = &[];
    for (index, (expected, actual)) in wanted.iter().zip(&given).enumerate() {
        if expected.starts_with(':') {
            if actual.is_empty() && index + 1 == wanted.len() && !empty_tail {
                return None;
            }
            param = actual;
        } else if expected.as_bytes() != *actual {
            return None;
        }
    }
    Some(param)
}

fn redirects(method: &Method, trimmed: &[u8]) -> bool {
    let runtime = (method == Method::GET)
        .then_some(RUNTIME_ROUTES.iter())
        .into_iter()
        .flatten()
        .any(|pattern| pattern.as_bytes() == trimmed);
    runtime
        || ROUTES
            .iter()
            .filter(|(route_method, _, _)| route_method == method)
            .any(|(_, pattern, _)| {
                capture(pattern, trimmed, true).is_some() || continues_after_param(pattern, trimmed)
            })
}

fn continues_after_param(pattern: &str, path: &[u8]) -> bool {
    let wanted: Vec<&str> = pattern.split('/').collect();
    let given: Vec<&[u8]> = path.split(|byte| *byte == b'/').collect();
    if given.len() >= wanted.len()
        || !given
            .len()
            .checked_sub(1)
            .is_some_and(|last| wanted[last].starts_with(':'))
    {
        return false;
    }
    wanted
        .iter()
        .zip(&given)
        .all(|(expected, actual)| expected.starts_with(':') || expected.as_bytes() == *actual)
}
