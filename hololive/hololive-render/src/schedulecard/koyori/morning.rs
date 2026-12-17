use super::{
    ClockInks, HASHTAG, OffInks, RowCtx, SlotPalette, StickerLayer, cap_left_rounded,
    draw_off_inline, draw_photo_clipped, draw_slot_list, draw_sticker_name, empty_dash, fit_name,
    std_row_style, studio_clock,
};
use crate::draw::canvas::{Canvas, Linear, stop};
use crate::draw::color::{Rgba, hex, rgba};
use crate::draw::geom::{Rect, Shape, circle, deg, poly, pt, rect};
use crate::draw::text::{Face, center, left, right, tracked, txt};
use crate::schedulecard::layout::{K_MAX, RowStyle};
use crate::schedulecard::prepare::{DOW_EN, DOW_KO, Day, View, weekday};
use crate::schedulecard::smartrows::{Spec, fit_rows};
use crate::schedulecard::theme::Background;

const CORAL: Rgba = hex(0xFF5886);
const ORANGE: Rgba = hex(0xFF9736);
const SUN: Rgba = hex(0xFFD84D);
const SKY: Rgba = hex(0x36B8E6);
const ESPRESSO: Rgba = hex(0x3D2622);
const SUB: Rgba = hex(0x85645C);
const WHITE: Rgba = hex(0xFFFFFF);
const ROW: RowStyle = std_row_style(Face::Bold, Face::Bold);

fn slot_pal() -> SlotPalette {
    SlotPalette {
        ink: ESPRESSO,
        sub: SUB,
        muted: hex(0xB29890),
        time_bg: hex(0xFFF3DB),
        time_fg: hex(0xD16808),
        time_border: Some(hex(0xFFD28A)),
        unsure_bg: hex(0xEBF9FE),
        unsure_fg: hex(0x1287B5),
        unsure_border: SKY,
        changed_bg: CORAL,
        changed_fg: WHITE,
        changed_border: None,
        cancelled_bg: hex(0xF5EFEA),
        tag_bg: hex(0xFFF0F5),
        tag_border: Some(hex(0xFFC2D6)),
        tag_fg: hex(0xD9366A),
        mark: rgba(0xFFD84D, 0.72),
        sep: hex(0xF0DEC8),
        sep_solid: false,
        cap_rx: 9.0,
        cap_h_base: 32.5,
    }
}

pub fn render(c: &mut Canvas<'_>, v: &View<'_>, bg: Background<'_>) {
    bg.paint(c, backdrop);
    header(c, v);
    rows(c, Rect::new(44.0, 290.0, c.w - 88.0, 1060.0), v);
    footer(c, &v.updated);
}

fn backdrop(c: &mut Canvas<'_>) {
    let (w, h) = (c.w, c.h);
    let stops = [stop(0.0, hex(0xFFF5D9)), stop(1.0, hex(0xFFEAF0))];
    c.fill_linear(
        &rect(0.0, 0.0, w, h),
        &Linear {
            from: pt(0.0, 0.0),
            to: pt(0.0, h),
            stops: &stops,
        },
    );
    sunbeams(c);
    top_studio_bar(c, w);
    sun_crown(c);
    c.fill(&rect(0.0, 1386.0, w, 54.0), ESPRESSO);
    c.fill(&Rect::new(34.0, 1399.0, 76.0, 28.0).rrect(6.0), SUN);
}

fn sunbeams(c: &mut Canvas<'_>) {
    let mut beams = Shape::default();
    for k in 0..12u8 {
        let a0 = deg(f64::from(k) * 30.0 - 8.0);
        let a1 = deg(f64::from(k) * 30.0 + 8.0);
        let r = 520.0;
        beams.add(poly(&[
            912.0,
            172.0,
            912.0 + r * a0.cos(),
            172.0 + r * a0.sin(),
            912.0 + r * a1.cos(),
            172.0 + r * a1.sin(),
        ]));
    }
    c.fill(&beams, rgba(0xFFFFFF, 0.34));
}

fn top_studio_bar(c: &mut Canvas<'_>, w: f64) {
    c.fill(&rect(0.0, 0.0, w, 48.0), CORAL);
    c.fill(&rect(0.0, 48.0, w, 5.0), SUN);
    c.fill(&Rect::new(34.0, 11.0, 96.0, 26.0).rrect(13.0), WHITE);
    c.fill(&circle(52.0, 24.0, 5.0), CORAL);
    c.fill(&Rect::new(928.0, 10.0, 118.0, 28.0).rrect(6.0), SUN);
}

fn sun_crown(c: &mut Canvas<'_>) {
    for k in 0..16u8 {
        let a = deg(f64::from(k) * 22.5);
        let al = deg(f64::from(k) * 22.5 - 6.5);
        let ar = deg(f64::from(k) * 22.5 + 6.5);
        let r_out = if k % 2 == 0 { 113.0 } else { 106.0 };
        let col = if k % 2 == 0 { SUN } else { ORANGE };
        c.fill(
            &poly(&[
                912.0 + 96.0 * al.cos(),
                172.0 + 96.0 * al.sin(),
                912.0 + r_out * a.cos(),
                172.0 + r_out * a.sin(),
                912.0 + 96.0 * ar.cos(),
                172.0 + 96.0 * ar.sin(),
            ]),
            col,
        );
    }
    c.fill(&circle(912.0, 172.0, 95.0), WHITE);
    c.fill(&circle(912.0, 172.0, 89.0), CORAL);
}

fn header(c: &mut Canvas<'_>, v: &View<'_>) {
    top_bar_labels(c);
    c.fill(&Rect::new(44.0, 76.0, 184.0, 30.0).rrect(15.0), ORANGE);
    c.text_mid(
        center(txt(15.0, Face::XBold), "아사코요! 스튜디오", 136.0, 91.0),
        WHITE,
    );
    let (name_t, shown) = fit_name(c, tracked(80.0, Face::Fat, 1.2), &v.name, 710.0);
    draw_sticker_name(
        c,
        left(name_t, &shown, 42.0, 158.0),
        CORAL,
        &[
            StickerLayer {
                col: hex(0xFFC97A),
                stroke: 14.0,
                offset: pt(3.0, 5.0),
            },
            StickerLayer {
                col: WHITE,
                stroke: 13.0,
                offset: pt(0.0, 0.0),
            },
        ],
    );
    chyron(c, &v.period);
    anchor_portrait(c, v);
}

fn top_bar_labels(c: &mut Canvas<'_>) {
    c.text_mid(
        center(tracked(13.5, Face::XBold, 1.0), "ON AIR", 90.0, 24.0),
        CORAL,
    );
    c.text_mid(
        left(
            txt(16.5, Face::Bold),
            "朝こよ!  모닝 브로드캐스트 주간 편성표",
            148.0,
            24.0,
        ),
        WHITE,
    );
    c.text_mid(
        center(tracked(15.5, Face::XBold, 0.6), "07:00 KST", 987.0, 24.0),
        ESPRESSO,
    );
}

fn anchor_portrait(c: &mut Canvas<'_>, v: &View<'_>) {
    let av = circle(912.0, 172.0, 84.0);
    draw_photo_clipped(
        c,
        v.photo,
        &av,
        (Rect::new(828.0, 88.0, 168.0, 168.0), hex(0xFFE0EC)),
    );
    studio_clock(
        c,
        (828.0, 232.0, 24.0),
        ClockInks {
            rim: ORANGE,
            face: WHITE,
            hand: ESPRESSO,
            accent: CORAL,
        },
    );
}

fn chyron(c: &mut Canvas<'_>, period: &str) {
    c.fill(
        &Rect::new(48.0, 220.0, 706.0, 46.0).rrect(12.0),
        rgba(0xE8C9B5, 0.55),
    );
    c.fill(&Rect::new(44.0, 216.0, 706.0, 46.0).rrect(12.0), SKY);
    let left_wing = cap_left_rounded(Rect::new(44.0, 216.0, 234.0, 46.0), 12.0, 14.0);
    c.fill(&left_wing, SUN);
    c.text_mid(
        center(tracked(24.5, Face::XBold, 0.8), period, 154.0, 239.0),
        ESPRESSO,
    );
    let ticker = format!("{HASHTAG}  ·  매일 즐거운 코요리 랩!");
    c.text_mid(center(txt(19.0, Face::Bold), &ticker, 508.0, 239.0), WHITE);
}

fn rows(c: &mut Canvas<'_>, area: Rect, v: &View<'_>) {
    let stub_w = 122.0;
    let time_x = area.x + stub_w + 22.0;
    let right_x = area.right() - 22.0;
    let pal = slot_pal();
    let spec = Spec {
        st: &ROW,
        inner_w: right_x - time_x,
        avail: area.h,
        gap: 9.5,
        min_row: 74.0,
        pad: 11.0,
        cap_h_base: pal.cap_h_base,
    };
    let fit = fit_rows(c.f, &v.days, &spec, K_MAX);
    let ctx = RowCtx {
        k: fit.k,
        time_x,
        right: right_x,
    };
    let mut ry = area.y;
    for cell in &fit.cells {
        row_card(
            c,
            Rect::new(area.x, ry, area.w, cell.h),
            cell,
            (stub_w, ctx, &pal),
        );
        ry += cell.h + spec.gap;
    }
}

fn row_card(
    c: &mut Canvas<'_>,
    b: Rect,
    cell: &crate::schedulecard::smartrows::Cell,
    layout: (f64, RowCtx, &SlotPalette),
) {
    let (stub_w, ctx, pal) = layout;
    let wd = weekday(cell.d.date);
    let is_tue = wd == 2;
    let fill = if cell.d.off() { hex(0xFFF7F4) } else { WHITE };
    let border = if is_tue { ORANGE } else { hex(0xEFD8C4) };
    c.fill(
        &Rect::new(b.x, b.y + 4.0, b.w, b.h).rrect(18.0),
        rgba(0xE8C9B5, 0.42),
    );
    let card = b.rrect(18.0);
    c.fill(&card, fill);
    day_stub(c, Rect::new(b.x, b.y, stub_w, b.h), &cell.d, wd);
    c.stroke(&card, if is_tue { 2.4 } else { 1.8 }, border);
    let cy = b.cy();
    if cell.d.slots.is_empty() {
        empty_dash(c, ctx.time_x, cy, hex(0xE8C9B5));
    } else if cell.d.off() {
        off_row(c, &cell.d, (ctx, cy), pal.mark);
    } else {
        draw_slot_list(c, cell, ctx, (pal, &ROW, b.y + (b.h - cell.content) / 2.0));
    }
}

fn day_stub(c: &mut Canvas<'_>, b: Rect, d: &Day, wd: usize) {
    let (bg, num_c, dow_c, top_c) = match wd {
        2 => (hex(0xFFF1C2), hex(0xD95D00), hex(0xB84E00), ORANGE),
        6 => (hex(0xE6F7FD), hex(0x0E84B3), hex(0x1897C7), SKY),
        0 => (hex(0xFFEBF1), hex(0xD93467), hex(0xE65380), CORAL),
        _ => (hex(0xFFF6E8), ESPRESSO, SUB, hex(0xF5BC78)),
    };
    c.fill(&cap_left_rounded(b, 18.0, 0.0), bg);
    c.fill(
        &Rect::new(b.x + 14.0, b.y + 9.0, b.w - 28.0, 5.0).rrect(2.5),
        top_c,
    );
    let inner_h = (b.h - 18.0).max(40.0);
    let inner_cy = b.y + 16.0 + inner_h / 2.0;
    let dk = (inner_h / 82.0).min(1.0);
    let day = format!("{:02}", d.date.day());
    let dow = format!("{} · {}", DOW_EN[wd], DOW_KO[wd]);
    draw_stub_labels(
        c,
        (b.cx(), inner_cy, dk),
        (&day, &dow, wd == 2),
        (num_c, dow_c),
    );
}

fn draw_stub_labels(
    c: &mut Canvas<'_>,
    geom: (f64, f64, f64),
    text: (&str, &str, bool),
    inks: (Rgba, Rgba),
) {
    let ((cx, cy, dk), (day, dow, is_tue), (num_c, dow_c)) = (geom, text, inks);
    if is_tue {
        let tag_t = txt((10.5 * dk).max(8.8), Face::XBold);
        c.text_mid(
            center(tag_t, "朝こよ! DAY", cx, cy - 25.0 * dk),
            hex(0xD95D00),
        );
        let num_t = txt((34.0 * dk).max(24.0), Face::Sign);
        c.text_mid(center(num_t, day, cx, cy - 1.5 * dk), num_c);
        let dow_t = txt((14.0 * dk).max(11.5), Face::XBold);
        c.text_mid(center(dow_t, dow, cx, cy + 23.0 * dk), dow_c);
        return;
    }
    let num_t = txt((36.0 * dk).max(29.0), Face::Sign);
    c.text_mid(center(num_t, day, cx, cy - 10.0 * dk), num_c);
    let dow_t = txt((14.2 * dk).max(12.2), Face::XBold);
    c.text_mid(center(dow_t, dow, cx, cy + 18.5 * dk), dow_c);
}

fn off_row(c: &mut Canvas<'_>, d: &Day, at: (RowCtx, f64), mark: Rgba) {
    let (ctx, cy) = at;
    c.fill(
        &Rect::new(ctx.time_x, cy - 15.0, 66.0, 30.0).rrect(15.0),
        hex(0xFFE6EE),
    );
    c.text_mid(
        center(txt(13.5, Face::XBold), "휴식", ctx.time_x + 33.0, cy),
        CORAL,
    );
    let max_w = (ctx.right - ctx.time_x - 90.0).max(120.0);
    let off_inks = OffInks {
        main: CORAL,
        sub: SUB,
        mark,
    };
    draw_off_inline(
        c,
        &d.slots[0],
        (pt(ctx.time_x + 82.0, cy), max_w),
        (ROW.main.scaled(ctx.k), ROW.sub.scaled(ctx.k), off_inks),
    );
}

fn footer(c: &mut Canvas<'_>, updated: &str) {
    c.text_mid(
        center(tracked(14.0, Face::XBold, 1.2), "INFO", 72.0, 1413.0),
        ESPRESSO,
    );
    c.text_mid(
        left(
            tracked(16.5, Face::Bold, 1.0),
            "HAKUI KOYORI  ·  ASAKOYO MORNING STUDIO",
            128.0,
            1413.0,
        ),
        hex(0xFFE8D6),
    );
    c.text_mid(
        right(tracked(17.5, Face::Bold, 0.2), updated, 1042.0, 1413.0),
        hex(0xFFD8B8),
    );
}
