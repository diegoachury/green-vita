//! Fixed-size Vita layout. Commands are applied after egui releases its borrows.
use crate::app::ui::widgets::fitted_text;
use crate::{
    App, AppCommand,
    gallery::{Action as A, Gallery, PAGE, share},
    i18n::I18n,
};
use egui::{Align2 as Align, Color32 as C, Rect, Stroke, StrokeKind, Ui, pos2, vec2};
const WHITE: C = C::from_rgb(241, 245, 249);
const GRAY: C = C::from_rgb(182, 190, 197);
const GREEN: C = C::from_rgb(125, 242, 150);
const DARK: C = C::from_rgb(35, 40, 45);
fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(x, y), vec2(w, h))
}
fn label(ui: &Ui, r: Rect, s: &str, size: f32, c: C) {
    fitted_text(
        ui.painter(),
        r.center(),
        Align::CENTER_CENTER,
        s,
        size,
        r.width() - 8.,
        c,
    );
}
fn hit(ui: &mut Ui, r: Rect, a: A, cmd: &mut Vec<AppCommand>) {
    if ui
        .interact(r, ui.next_auto_id(), egui::Sense::click())
        .clicked()
    {
        cmd.push(AppCommand::Gallery(a))
    }
    ui.skip_ahead_auto_ids(1);
}
fn button(ui: &mut Ui, r: Rect, s: &str, selected: bool, a: A, cmd: &mut Vec<AppCommand>) {
    ui.painter().rect_filled(
        r,
        12.,
        if selected {
            C::from_rgb(8, 103, 58)
        } else {
            DARK
        },
    );
    if selected {
        ui.painter()
            .rect_stroke(r, 12., Stroke::new(1.6_f32, GREEN), StrokeKind::Inside);
    }
    label(ui, r, s, 17., WHITE);
    hit(ui, r, a, cmd)
}
fn clock(ms: u64) -> String {
    format!("{}:{:02}", ms / 60000, ms / 1000 % 60)
}
fn arrow(ui: &mut Ui, r: Rect, right: bool, a: A, cmd: &mut Vec<AppCommand>) {
    ui.painter().rect_filled(r, 12., DARK);
    let dir = if right { 1. } else { -1. };
    let c = r.center();
    for y in [-8., 8.] {
        ui.painter().line_segment(
            [c + vec2(dir * 4., 0.), c + vec2(-dir * 4., y)],
            Stroke::new(2.4_f32, GREEN),
        );
    }
    hit(ui, r, a, cmd);
}
pub(crate) fn show(ctx: &egui::Context, app: &App, g: &Gallery, cmd: &mut Vec<AppCommand>) {
    let i = I18n::new(app.settings.locale);
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(C::from_rgb(10, 13, 15)))
        .show(ctx, |ui| {
            let sharing = g.sending.is_some() || g.offline;
            if g.detail && !sharing && !g.controls {
                picture(ui, g, rect(0., 0., 738., 418.), cmd);
                return;
            }
            button(
                ui,
                rect(13., 10., 102., 37.),
                &i.text("action-back"),
                false,
                A::Exit,
                cmd,
            );
            if sharing {
                sharing_ui(ui, g, &i, cmd);
                return;
            }
            if g.detail {
                let item = &g.items[g.current()];
                let ext = if item.video { "MKV" } else { "PNG" };
                label(
                    ui,
                    rect(130., 9., 478., 39.),
                    &format!(
                        "{} UTC   ·   {}   ·   {:.1} MB",
                        item.date(),
                        ext,
                        item.bytes as f64 / 1e6
                    ),
                    18.,
                    WHITE,
                );
                label(
                    ui,
                    rect(606., 10., 116., 37.),
                    &format!("{} / {}", g.cursor + 1, g.visible.len()),
                    16.,
                    GRAY,
                );
                picture(ui, g, rect(0., 53., 738., 305.), cmd);
                if g.err {
                    let r = rect(100., 276., 538., 48.);
                    ui.painter().rect_filled(r, 8., DARK);
                    label(ui, r, &i.text("gallery-error"), 16., WHITE);
                }
                arrow(ui, rect(16., 365., 60., 43.), false, A::Step(false), cmd);
                arrow(ui, rect(661., 365., 60., 43.), true, A::Step(true), cmd);
                if item.video {
                    button(
                        ui,
                        rect(98., 365., 178., 43.),
                        &i.text(if g.paused {
                            "gallery-resume"
                        } else if g.running() {
                            "gallery-pause"
                        } else {
                            "gallery-play"
                        }),
                        !g.focus_share,
                        A::Toggle,
                        cmd,
                    );
                    let mut when = clock(g.ms);
                    if let Some(&ms) = g.durations.get(&g.current()) {
                        when += &format!(" / {}", clock(ms))
                    }
                    label(ui, rect(280., 366., 174., 42.), &when, 17., GRAY);
                }
                button(
                    ui,
                    rect(if item.video { 461. } else { 276. }, 365., 178., 43.),
                    &i.text("gallery-share"),
                    g.focus_share,
                    A::Share,
                    cmd,
                );
                return;
            }
            fitted_text(
                ui.painter(),
                pos2(135., 28.),
                Align::LEFT_CENTER,
                &i.text("gallery-title"),
                24.,
                210.,
                WHITE,
            );
            for (n, key) in ["gallery-all", "gallery-photos", "gallery-videos"]
                .iter()
                .enumerate()
            {
                let r = rect(365. + n as f32 * 120., 10., 116., 37.);
                let on = g.filter == n;
                ui.painter()
                    .rect_filled(r, 18., if on { WHITE } else { DARK });
                if g.tabs && on {
                    ui.painter().rect_stroke(
                        r,
                        18.,
                        Stroke::new(3.0_f32, GREEN),
                        StrokeKind::Outside,
                    );
                }
                label(ui, r, &i.text(key), 16., if on { DARK } else { WHITE });
                hit(ui, r, A::Filter(n), cmd);
            }
            if g.visible.is_empty() {
                if g.loading() {
                    ui.put(rect(350., 190., 38., 38.), egui::Spinner::new());
                } else {
                    label(
                        ui,
                        rect(30., 126., 678., 161.),
                        &i.text(if g.err {
                            "gallery-error"
                        } else {
                            "gallery-empty"
                        }),
                        20.,
                        GRAY,
                    );
                }
                return;
            }
            let first = g.cursor / PAGE * PAGE;
            let item = &g.items[g.current()];
            fitted_text(
                ui.painter(),
                pos2(17., 72.),
                Align::LEFT_CENTER,
                &format!("{} UTC", item.date()),
                17.,
                400.,
                WHITE,
            );
            fitted_text(
                ui.painter(),
                pos2(719., 72.),
                Align::RIGHT_CENTER,
                &format!("{} / {}", g.cursor + 1, g.visible.len()),
                16.,
                160.,
                GRAY,
            );
            for (j, &id) in g.page().iter().enumerate() {
                let item = &g.items[id];
                let r = rect(
                    16. + (j % 4) as f32 * 178.,
                    94. + (j / 4) as f32 * 131.,
                    172.,
                    125.,
                );
                ui.painter().rect_filled(r, 5., DARK);
                if let Some(Some(tx)) = g.previews.get(&id) {
                    let frac =
                        (r.aspect_ratio() / (tx.size()[0] as f32 / tx.size()[1] as f32)).min(1.);
                    ui.painter()
                        .image(tx.id(), r, rect((1. - frac) * 0.5, 0., frac, 1.), WHITE);
                } else {
                    label(ui, r, if item.video { "MKV" } else { "PNG" }, 20., GRAY);
                }
                if item.video {
                    let s = g
                        .durations
                        .get(&id)
                        .map(|&ms| clock(ms))
                        .unwrap_or_else(|| "MKV".into());
                    let b = rect(r.right() - 80., r.bottom() - 30., 75., 25.);
                    ui.painter().rect_filled(b, 6., C::from_black_alpha(190));
                    let p = b.left_center() + vec2(10., 0.);
                    ui.painter().add(egui::Shape::convex_polygon(
                        vec![p + vec2(0., -6.), p + vec2(0., 6.), p + vec2(9., 0.)],
                        WHITE,
                        Stroke::NONE,
                    ));
                    label(ui, b.translate(vec2(8., 0.)), &s, 14., WHITE);
                }
                if !g.tabs && first + j == g.cursor {
                    ui.painter().rect_stroke(
                        r.expand(1.),
                        5.,
                        Stroke::new(3.0_f32, GREEN),
                        StrokeKind::Inside,
                    );
                }
                hit(ui, r, A::Open(first + j), cmd)
            }
            if first > 0 {
                arrow(ui, rect(16., 363., 70., 44.), false, A::Page(false), cmd)
            }
            if first + PAGE < g.visible.len() {
                arrow(ui, rect(652., 363., 70., 44.), true, A::Page(true), cmd)
            }
            let n = g.items.iter().filter(|x| x.video).count();
            label(
                ui,
                rect(100., 362., 538., 45.),
                &format!(
                    "{} {}   ·   {} {}",
                    g.items.len() - n,
                    i.text("gallery-photos"),
                    n,
                    i.text("gallery-videos")
                ),
                16.,
                GRAY,
            );
        });
}

fn picture(ui: &mut Ui, g: &Gallery, r: Rect, cmd: &mut Vec<AppCommand>) {
    ui.painter().rect_filled(r, 0., C::BLACK);
    if let Some(tx) = g
        .poster
        .as_ref()
        .or_else(|| g.previews.get(&g.current()).and_then(|p| p.as_ref()))
    {
        let size = tx.size_vec2();
        let scale = (r.width() / size.x).min(r.height() / size.y);
        ui.painter().image(
            tx.id(),
            Rect::from_center_size(r.center(), size * scale),
            rect(0., 0., 1., 1.),
            C::WHITE,
        );
    } else if !g.err {
        label(ui, r, "...", 28., GRAY);
    }
    hit(ui, r, A::Controls, cmd)
}
fn sharing_ui(ui: &mut Ui, g: &Gallery, i: &I18n, cmd: &mut Vec<AppCommand>) {
    label(
        ui,
        rect(123., 8., 490., 42.),
        &i.text("gallery-share"),
        23.,
        WHITE,
    );
    let Some(s) = &g.sending else {
        label(
            ui,
            rect(24., 138., 690., 80.),
            &i.text("gallery-offline"),
            19.,
            WHITE,
        );
        return;
    };
    let status = s.status();
    if status == share::READY {
        let size = 199.;
        let qr = rect((738. - size) / 2., 104., size, size);
        ui.painter().rect_filled(qr.expand(11.), 7., C::WHITE);
        ui.scope_builder(egui::UiBuilder::new().max_rect(qr), |ui| {
            super::token_setup::draw_qr(ui, &s.url, size)
        });
        label(
            ui,
            rect(28., 50., 682., 35.),
            &i.text("gallery-scan"),
            17.,
            WHITE,
        );
        label(
            ui,
            rect(20., 324., 698., 34.),
            &i.text("gallery-warning"),
            17.,
            GREEN,
        );
        label(
            ui,
            rect(200., 360., 338., 40.),
            &format!("{} s", s.seconds()),
            17.,
            WHITE,
        );
    } else {
        let key = match status {
            share::REQUEST => "gallery-request",
            share::SENDING => "gallery-sending",
            share::DONE => "gallery-sent",
            share::EXPIRED => "gallery-expired",
            _ => "gallery-error",
        };
        label(ui, rect(20., 126., 698., 70.), &i.text(key), 19., WHITE);
        if status == share::REQUEST {
            let file = &g.items[g.current()];
            label(
                ui,
                rect(40., 191., 658., 38.),
                &format!(
                    "{}   ·   {:.1} MB",
                    if file.video { "MKV" } else { "PNG" },
                    file.bytes as f64 / 1e6
                ),
                18.,
                GRAY,
            );
            button(
                ui,
                rect(240., 252., 258., 50.),
                &i.text("gallery-allow"),
                true,
                A::Allow,
                cmd,
            )
        }
    }
}
