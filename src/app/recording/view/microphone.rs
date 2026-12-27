use super::*;

// A meter, not a gain control. The scale matches Meter in windows::audio.
fn level_label(level: u32) -> String {
    if level == 0 {
        return tr!("Тишина", "Silent").into();
    }
    let db = (level.min(1000) as f32 * 0.06 - 60.).round() as i32;
    format!("{db} dB")
}

fn meter(level: u32) -> impl IntoElement {
    let fraction = level.min(1000) as f32 / 1000.;
    canvas(
        |_, _, _| (),
        move |area, _, window, _| {
            let count = (f32::from(area.size.width) / 7.).floor().clamp(8., 80.) as usize;
            let step = area.size.width / count as f32;
            for n in 0..count {
                let position = n as f32 / count as f32;
                let color = if position >= fraction {
                    HOVER
                } else if position >= 0.90 {
                    RED
                } else if position >= 0.75 {
                    0xffc15d
                } else {
                    ACCENT
                };
                let bar = Bounds::new(
                    point(area.left() + step * n as f32, area.top()),
                    size((step - px(2.)).max(px(1.)), area.size.height),
                );
                window.paint_quad(fill(bar, rgb(color)).corner_radii(px(1.5)));
            }
        },
    )
    .h(px(10.))
    .flex_1()
    .min_w(px(20.))
}

impl Panel {
    pub(super) fn microphone_panel(&self, cx: &Context<Self>) -> Div {
        let mic = &self.mic;
        let current = mic.label(mic.selected().unwrap_or(usize::MAX));
        let header = strip("microphone-select", 0.)
            .h(px(34.))
            .gap(px(7.))
            .flex_none()
            .child(
                row()
                    .id("mic-selector")
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .px(px(10.))
                    .gap(px(6.))
                    .rounded(px(7.))
                    .bg(rgb(CONTROL))
                    .cursor_pointer()
                    .on_click(click(cx, Action::MicList))
                    .hover(|r| r.bg(rgb(HOVER)))
                    .child(
                        div()
                            .text_size(px(13.))
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .child(current),
                    )
                    .child(icon(
                        if mic.expanded { Icon::Up } else { Icon::Down },
                        MUTED,
                        15.,
                    )),
            )
            .child(
                row()
                    .id("mic-refresh")
                    .h_full()
                    .gap(px(5.))
                    .px(px(10.))
                    .flex_none()
                    .rounded(px(7.))
                    .bg(rgb(CONTROL))
                    .cursor_pointer()
                    .on_click(click(cx, Action::RefreshMic))
                    .hover(|r| r.bg(rgb(HOVER)))
                    .child(icon(Icon::Reset, MUTED, 15.))
                    .child(div().text_size(px(12.)).child(tr!("Обновить", "Refresh"))),
            );
        let mut group = column().gap(px(6.)).flex_none().w_full().child(header);
        if mic.expanded {
            let mut list = column()
                .id("microphone-list")
                .flex_none()
                .w_full()
                .max_h(px(154.))
                .p(px(4.))
                .gap(px(2.))
                .overflow_y_scroll()
                .track_scroll(&mic.scroll)
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(HOVER))
                .bg(rgb(CONTROL));
            for i in 0..mic.choices() {
                let on = mic.selected() == Some(i);
                let highlight = mic.highlighted == i;
                list = list.child(
                    row()
                        .id(("capture-input", i))
                        .w_full()
                        .flex_none()
                        .min_h(px(32.))
                        .gap(px(9.))
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(5.))
                        .text_size(px(12.5))
                        .cursor_pointer()
                        .when(highlight, |b| b.bg(rgb(HOVER)))
                        .when(on, |b| b.text_color(rgb(ACCENT)))
                        .hover(|b| b.bg(rgb(ACTIVE)))
                        .on_click(click(cx, Action::PickMic(i)))
                        .child(
                            div()
                                .w(px(15.))
                                .flex_none()
                                .when(on, |b| b.child(icon(Icon::Check, ACCENT, 15.))),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .whitespace_normal()
                                .overflow_hidden()
                                .child(mic.label(i)),
                        ),
                );
            }
            group = group.child(list);
        }
        let status =
            if let Some(error) = &mic.error {
                div()
                    .w_full()
                    .flex_none()
                    .text_color(rgb(RED))
                    .text_size(px(12.5))
                    .whitespace_normal()
                    .child(error.clone())
            } else {
                let value = mic.level.unwrap_or(0);
                let name = if mic.level.is_some() {
                    tr!("Уровень микрофона", "Microphone level")
                } else {
                    tr!("Проверка входа…", "Checking input…")
                };
                strip("mic-level", 0.)
                    .w_full()
                    .flex_none()
                    .h(px(21.))
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
                    .gap(px(9.))
                    .child(div().flex_none().child(name))
                    .child(meter(value))
                    .child(div().w(px(60.)).text_right().flex_none().child(
                        if mic.level.is_some() {
                            level_label(value)
                        } else {
                            "…".to_owned()
                        },
                    ))
            };
        group.child(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn level_units_follow_the_device_meter() {
        assert_eq!(level_label(0), "Тишина");
        assert_eq!(level_label(500), "-30 dB");
        assert_eq!(level_label(1000), "0 dB");
        assert_eq!(level_label(u32::MAX), "0 dB");
    }
}
