//! One opaque 960-pixel strip, composed only when a reading changes.
//! Both presentation paths and the PNG writer use the same pixels.
use super::hud_overlay::{self, GlyphCache, OverlayText, rgb};
use crate::pipeline::dashboard::{Values, device, values};

pub(crate) const W: usize = 960;
pub(crate) const H: usize = 78;
#[derive(Clone, PartialEq)]
pub(crate) struct Bar {
    readings: Option<Values>,
    badge: &'static str,
    shot: u8,
    pub(crate) hidden: bool,
    seconds: Option<u64>,
    notice: String,
    failed_photo: bool,
}
impl Bar {
    pub(crate) fn new(
        status: &str,
        enabled: bool,
        badge: &'static str,
        shot: u8,
        hidden: bool,
    ) -> Self {
        Self {
            readings: (enabled && !hidden).then(|| values(status, device())),
            badge,
            shot,
            hidden,
            seconds: None,
            notice: String::new(),
            failed_photo: false,
        }
    }
    pub(crate) fn feedback(
        mut self,
        seconds: Option<u64>,
        state: &crate::pipeline::dashboard::Feedback,
        translate: impl Fn(&'static str) -> String,
    ) -> Self {
        self.seconds = seconds;
        if let Some(ok) = state.photo() {
            self.failed_photo = !ok;
            self.notice = translate(if ok {
                "capture-photo-saved"
            } else {
                "capture-photo-failed"
            });
        }
        if state.video() {
            if !self.notice.is_empty() {
                self.notice.push_str("   /   ");
            }
            self.notice.push_str(&translate("capture-video-saved"));
        }
        self
    }
    pub(crate) fn paint(&self, cache: &mut GlyphCache) -> Vec<u32> {
        let mut c = Canvas(vec![0; W * H]);
        let white = rgb(234, 242, 255);
        let gray = rgb(153, 172, 195);
        let blue = rgb(86, 178, 255);
        let green = rgb(71, 224, 174);
        let red = rgb(255, 95, 110);
        let amber = rgb(255, 199, 98);
        let bg = rgb(14, 21, 33);
        let mut texts = vec![];
        if self.hidden {
            c.rect(910, 3, 46, 34, 12, bg);
            c.line(927, 17, 933, 23, white);
            c.line(933, 23, 939, 17, white);
            return c.0;
        }
        if let Some(Values([fps, res, up, down, video, gap, qf, wifi, bat])) = &self.readings {
            c.rect(4, 3, 952, 34, 12, bg);
            let mut label = |left: usize, right: usize, value: String, color: u32| {
                let size =
                    (17.0f32).min((right - left) as f32 / (value.len().max(1) as f32 * 0.55));
                let width = hud_overlay::mono_advance(size) * value.len() as f32;
                texts.push(OverlayText {
                    x: ((left + right) as f32 - width) / 2.,
                    y: 20. - size / 2.,
                    size_px: size,
                    align_right: false,
                    color,
                    text: value,
                });
            };
            label(10, 86, format!("{fps} FPS"), green);
            label(89, 176, res.clone(), white);
            for x in [88, 178, 381, 501, 642, 740, 905] {
                c.rect(x, 11, 1, 18, 0, rgb(46, 59, 79));
            }
            for (x, dir, col) in [(195, -1, red), (291, 1, blue)] {
                c.rect(
                    x - 11,
                    9,
                    22,
                    22,
                    7,
                    if dir < 0 {
                        rgb(58, 31, 44)
                    } else {
                        rgb(18, 45, 74)
                    },
                );
                let tip = (20 + dir * 6) as usize;
                let wing = (20 + dir) as usize;
                c.line(x, 14, x, 26, col);
                c.line(x - 5, wing, x, tip, col);
                c.line(x + 5, wing, x, tip, col);
            }
            label(207, 276, format!("{up} kbps"), red);
            label(303, 378, format!("{down} Mbps"), blue);
            // Outlined video window and play glyph.
            c.rect(389, 13, 19, 14, 3, gray);
            c.rect(391, 15, 15, 10, 2, bg);
            for dx in 0..5 {
                c.rect(396 + dx, 16 + dx, 1, 9 - 2 * dx, 0, white);
            }
            label(411, 498, format!("{video} kbps"), white);
            let points = [
                (509, 21),
                (514, 21),
                (517, 13),
                (522, 27),
                (525, 20),
                (530, 20),
            ];
            for w in points.windows(2) {
                c.line(w[0].0, w[0].1, w[1].0, w[1].1, amber);
            }
            label(531, 586, format!("{gap}ms"), white);
            label(
                587,
                639,
                format!("QF {qf}"),
                if qf == "0" { gray } else { amber },
            );
            // Wi-Fi arcs.
            for r in [7., 12.] {
                for x in -10i32..=10 {
                    if (x.abs() as f32) > r * 0.82 {
                        continue;
                    }
                    let y = 26. - (r * r - (x * x) as f32).sqrt();
                    c.rect((659 + x) as usize, y.round() as usize, 2, 2, 0, blue);
                }
            }
            c.rect(658, 25, 4, 4, 2, blue);
            label(671, 708, wifi.clone(), white);
            let level = bat
                .trim_end_matches('+')
                .trim_end_matches('%')
                .parse::<usize>()
                .unwrap_or(0)
                .min(100);
            c.rect(713, 13, 22, 14, 3, gray);
            c.rect(715, 15, 18, 10, 1, bg);
            c.rect(736, 18, 2, 5, 0, gray);
            c.rect(
                716,
                16,
                level * 16 / 100,
                8,
                1,
                if level <= 15 { red } else { green },
            );
            // Battery percentage fits alongside the battery icon by sharing its label with Wi-Fi.
            label(741, 782, bat.clone(), if level <= 15 { red } else { white });
        } else {
            c.rect(780, 3, 176, 34, 12, bg);
        }
        let active = matches!(self.badge, "REC" | "REC ...");
        let failed = self.badge.starts_with("REC !");
        if active {
            c.rect(789, 14, 12, 12, 3, red);
            texts.push(OverlayText {
                x: 807.,
                y: 6.,
                size_px: 11.,
                align_right: false,
                color: red,
                text: if self.badge == "REC" { "REC" } else { "..." }.into(),
            });
            if let Some(n) = self.seconds {
                texts.push(OverlayText {
                    x: 807.,
                    y: 18.,
                    size_px: 14.,
                    align_right: false,
                    color: white,
                    text: format!("{n:02}s"),
                });
            }
        } else if self.badge.is_empty() {
            c.rect(805, 12, 16, 16, 8, red);
            c.rect(808, 15, 10, 10, 5, bg);
            c.rect(810, 17, 6, 6, 3, red);
        } else {
            texts.push(OverlayText {
                x: 787.,
                y: 13.,
                size_px: 13.,
                align_right: false,
                color: if failed { red } else { amber },
                text: match self.badge {
                    "REC ! <64 MiB" => "<64MB",
                    "SAVE ..." => "SAVE",
                    _ => "REC !",
                }
                .into(),
            });
        }
        c.rect(845, 11, 1, 18, 0, rgb(46, 59, 79));
        let camera = match self.shot {
            1 => amber,
            2 => green,
            3 => red,
            _ => white,
        };
        c.rect(872, 14, 21, 15, 4, camera);
        c.rect(874, 16, 17, 11, 2, bg);
        c.rect(878, 11, 9, 4, 2, camera);
        c.rect(878, 17, 9, 9, 4, camera);
        c.rect(880, 19, 5, 5, 2, bg);
        if self.shot == 2 {
            c.rect(893, 8, 5, 5, 2, green);
        }
        if active || self.shot == 1 {
            c.rect(927, 18, 12, 10, 2, gray);
            c.rect(929, 12, 8, 10, 4, gray);
            c.rect(931, 14, 4, 4, 1, bg);
        } else {
            c.line(926, 23, 933, 16, gray);
            c.line(933, 16, 940, 23, gray);
        }
        if !self.notice.is_empty() {
            let count = self.notice.chars().count() as f32;
            let size = (880. / (count * 0.64)).min(18_f32);
            let len = (hud_overlay::mono_advance(size) * count).ceil() as usize;
            let left = W.saturating_sub(len) / 2;
            c.rect(left.saturating_sub(13), 43, len + 26, 32, 10, bg);
            texts.push(OverlayText {
                x: left as f32,
                y: 59. - size / 2.,
                size_px: size,
                align_right: false,
                color: if self.failed_photo { amber } else { green },
                text: self.notice.clone(),
            });
        }
        let glyphs = hud_overlay::rasterize(&texts, cache, W as u32, H as u32);
        // SAFETY: a full contiguous RGBA buffer of W*H pixels, owned by the worker.
        unsafe {
            glyphs.blit(
                c.0.as_mut_ptr() as usize,
                (W * 4) as u32,
                W as u32,
                H as u32,
            );
        }
        c.0
    }
}

struct Canvas(Vec<u32>);
impl Canvas {
    fn rect(&mut self, x: usize, y: usize, w: usize, h: usize, r: usize, color: u32) {
        let r = r.min(w / 2).min(h / 2);
        for j in 0..h {
            let dy = r.saturating_sub(j.min(h - 1 - j)) as f32;
            let inset = (r as f32 - ((r * r) as f32 - dy * dy).sqrt()).round() as usize;
            let i = (y + j) * W + x;
            self.0[i + inset..i + w - inset].fill(color);
        }
    }
    fn line(&mut self, x: usize, y: usize, u: usize, v: usize, color: u32) {
        let n = x.abs_diff(u).max(y.abs_diff(v)).max(1);
        for i in 0..=n {
            self.rect(
                (x * (n - i) + u * i + n / 2) / n,
                (y * (n - i) + v * i + n / 2) / n,
                2,
                2,
                0,
                color,
            );
        }
    }
}
