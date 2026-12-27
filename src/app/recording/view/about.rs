use super::*;
use crate::brand::{self, License};

fn link(cx: &Context<Panel>, text: &'static str, url: &'static str) -> Stateful<Div> {
    row()
        .id(url)
        .gap(px(4.))
        .py(px(4.))
        .cursor_pointer()
        .text_color(rgb(ACCENT))
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .hover(|s| s.underline())
        .on_click(click(cx, Action::OpenSite(url)))
        .child(text)
        .child("↗")
}

impl Panel {
    pub(super) fn about(&self, cx: &Context<Self>) -> Div {
        let version = format!("v{}", brand::VERSION);
        let mut content=column().w_full().flex_none().pt(px(16.)).pb(px(10.)).gap(px(12.))
            .child(row().gap(px(14.)).child(brand::logo(56.))
            .child(column().flex_1().gap(px(2.))
                .child(row().text_size(px(23.)).font_weight(FontWeight::BOLD)
                    .child(div().text_color(rgb(ACCENT)).child("DD>"))
                    .child(brand::PRODUCT)
                    .child(div().ml(px(10.)).py(px(2.)).px(px(6.)).text_size(px(12.)).rounded(px(5.))
                        .bg(rgb(ACTIVE)).text_color(rgb(ACCENT)).child(version)))
                .child(div().text_color(rgb(MUTED)).text_size(px(13.))
                    .child(tr!("Разработчик — DD · © 2026","Developed by DD · © 2026")))))
            .child(row().gap(px(22.))
                .child(link(cx,tr!("Проект на GitHub","GitHub repository"),brand::PROJECT))
                .child(link(cx,"@nisaev",brand::DEVELOPER)))
            .child(div().text_size(px(13.)).whitespace_normal().text_color(rgb(MUTED))
                .child(tr!("Snimzo обрабатывает файлы локально. Снимки и записи остаются у вас. Внешние ссылки открываются в браузере.",
                    "Snimzo processes files locally. Screenshots and recordings stay on your device. Links open in your browser.")))
            .child(div().h(px(1.)).bg(rgb(CONTROL)))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(tr!("Компоненты и лицензии","Components and licenses")));
        for (index, (name, license, url, kind)) in [
            ("Snimzo · DD", "MIT", None, License::Snimzo),
            (
                "GPUI 0.2.2 · Zed",
                "Apache 2.0",
                Some("https://gpui.rs/"),
                License::Gpui,
            ),
            (
                "Rust",
                "Apache 2.0 / MIT",
                Some("https://rust-lang.org/"),
                License::Rust,
            ),
            (
                "FFmpeg 9.1",
                "GPL v3",
                Some("https://ffmpeg.org/"),
                License::Ffmpeg,
            ),
            (
                tr!("Зависимости Rust", "Rust dependencies"),
                tr!("Уведомления", "Notices"),
                None,
                License::Dependencies,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            if cfg!(unix) && kind == License::Ffmpeg {
                continue;
            }
            let active = self.license == Some(kind);
            content = content.child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(10.))
                    .min_h(px(31.))
                    .child(match url {
                        Some(url) => div().child(link(cx, name, url)),
                        None => div().text_size(px(13.)).child(name),
                    })
                    .child(
                        row()
                            .id(("component-license", index))
                            .rounded(px(6.))
                            .py(px(5.))
                            .px(px(9.))
                            .gap(px(9.))
                            .cursor_pointer()
                            .text_size(px(12.))
                            .bg(rgb(if active { ACTIVE } else { CONTROL }))
                            .hover(|s| s.bg(rgb(HOVER)))
                            .on_click(click(cx, Action::ReadLicense(kind)))
                            .child(license)
                            .child(icon(if active { Icon::Up } else { Icon::Down }, MUTED, 13.)),
                    ),
            );
            if active {
                #[cfg(windows)]
                if kind == License::Ffmpeg {
                    content = content.child(link(
                        cx,
                        tr!(
                            "Исходники и сборка FFmpeg",
                            "FFmpeg source and build instructions"
                        ),
                        brand::ENCODER_NOTICES,
                    ));
                }
                let page = if kind == License::Dependencies {
                    let pages = brand::notice_pages();
                    let at = self.notice_page;
                    content = content.child(
                        strip("notice-pages", 0.)
                            .w_full()
                            .justify_between()
                            .text_size(px(13.))
                            .child(button(
                                cx,
                                tr!("Назад", "Previous"),
                                Action::NoticePage(at.saturating_sub(1)),
                                at > 0,
                            ))
                            .child(format!("{} / {}", at + 1, pages.len()))
                            .child(button(
                                cx,
                                tr!("Далее", "Next"),
                                Action::NoticePage(at + 1),
                                at + 1 < pages.len(),
                            )),
                    );
                    pages[at]
                } else {
                    kind.body()
                };
                let mut body = column()
                    .id(("license-text", index + 10 * self.notice_page))
                    .w_full()
                    .flex_none()
                    .max_h(px(206.))
                    .overflow_y_scroll()
                    .p(px(12.))
                    .rounded(px(7.))
                    .bg(rgb(CONTROL))
                    .gap(px(8.))
                    .whitespace_normal()
                    .text_size(px(12.))
                    .line_height(px(17.));
                // Flow legal paragraphs to the actual width, even on high DPI monitors.
                for part in page.split("\n\n") {
                    let text = part.split_whitespace().collect::<Vec<_>>().join(" ");
                    if !text.is_empty() {
                        body = body.child(div().flex_none().w_full().child(text));
                    }
                }
                content = content.child(body);
            }
        }
        let note = if cfg!(windows) {
            tr!("MIT относится к коду и графике Snimzo. Установщик включает отдельную программу FFmpeg и её лицензию GPLv3.",
                "MIT covers Snimzo code and artwork. Setup includes FFmpeg as a separate program under GPLv3.")
        } else {
            tr!("MIT относится к коду и графике Snimzo. У системных библиотек собственные лицензии.",
                "MIT covers Snimzo code and artwork. System libraries keep their own licenses.")
        };
        content.child(
            div()
                .text_color(rgb(MUTED))
                .whitespace_normal()
                .text_size(px(12.5))
                .child(note),
        )
    }
}
