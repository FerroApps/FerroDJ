//! The automix panel, beside the library: the automix switch, its playlist (the queue: tracks come
//! from the library by drag and drop, menu or Ctrl+Enter) and the transition options.

use super::{fmt_time_short, theme};
use crate::app::DjCraftApp;
use crate::automix::{LengthUnit, Refill, RefillSource, StartMode, TransitionStyle};
use djcraft_i18n::{msg, tr, trf, trnf};
use egui::{RichText, Sense};
use serde_json::json;

/// Drag payload for reordering queue rows (index in the queue).
#[derive(Clone, Copy)]
pub struct QueueDrag(pub usize);

/// What was just dropped on `resp`, if it is a `T`. (egui's own call takes the payload whatever its
/// type, so asking for one type first would lose the other.)
fn dropped<T: std::any::Any + Send + Sync>(resp: &egui::Response) -> Option<std::sync::Arc<T>> {
    egui::DragAndDrop::has_payload_of_type::<T>(&resp.ctx).then(|| resp.dnd_release_payload::<T>()).flatten()
}

const LENGTHS: [(LengthUnit, f64); 7] = [
    (LengthUnit::Beats, 4.0),
    (LengthUnit::Beats, 8.0),
    (LengthUnit::Beats, 16.0),
    (LengthUnit::Beats, 32.0),
    (LengthUnit::Seconds, 5.0),
    (LengthUnit::Seconds, 10.0),
    (LengthUnit::Seconds, 20.0),
];

/// Sync ranges offered (percent of tempo change).
const SYNC_RANGES: [f64; 5] = [4.0, 6.0, 8.0, 10.0, 16.0];

fn sync_range_label(v: f64) -> String {
    trf!("Sync within ±{percent} %", percent = format!("{v:.0}"))
}

fn refill_label(r: Refill) -> &'static str {
    match r {
        Refill::Off => tr("When empty: stop"),
        Refill::Repeat => tr("When empty: repeat list"),
        Refill::Shuffle => tr("When empty: shuffle list"),
        Refill::Smart => tr("When empty: pick matching tracks"),
    }
}

fn source_label(s: RefillSource) -> &'static str {
    match s {
        RefillSource::View => tr("From the list in view"),
        RefillSource::Library => tr("From the whole library"),
    }
}

fn length_label(unit: LengthUnit, v: f64) -> String {
    match unit {
        LengthUnit::Beats => trnf!(v.round() as u64, "{n} beat", "{n} beats"),
        LengthUnit::Seconds => trf!("{seconds} s", seconds = format!("{v:.0}")),
    }
}

/// How transitions are made and what happens when the playlist runs out.
fn options(app: &mut DjCraftApp, ui: &mut egui::Ui) {
    let mut cfg = app.config.automix;
    let before = cfg;
    ui.horizontal_wrapped(|ui| {
        let style = egui::ComboBox::from_id_salt("am_style")
            .selected_text(tr(cfg.style.label()))
            .width(theme::tokens().field_sm + theme::tokens().space_lg)
            .show_ui(ui, |ui| {
                for s in TransitionStyle::ALL {
                    ui.selectable_value(&mut cfg.style, s, tr(s.label()));
                }
            });
        super::a11y::combo(&style.response, tr("Transition style"), tr(before.style.label()));
        let length = egui::ComboBox::from_id_salt("am_len")
            .selected_text(length_label(cfg.unit, cfg.length))
            .width(theme::tokens().fx_select_w)
            .show_ui(ui, |ui| {
                for (u, v) in LENGTHS {
                    let sel = cfg.unit == u && (cfg.length - v).abs() < 1e-9;
                    if ui.selectable_label(sel, length_label(u, v)).clicked() {
                        cfg.unit = u;
                        cfg.length = v;
                    }
                }
            });
        super::a11y::combo(
            &length.response,
            tr("Transition length"),
            &length_label(before.unit, before.length),
        );
        ui.checkbox(&mut cfg.sync, tr("Sync"))
            .on_hover_text(tr("Tempo-sync the incoming track (key lock on)"));
        // Automix: tempo sanity, only within this range (double and half tempo count).
        let range = ui
            .add_enabled_ui(cfg.sync, |ui| {
                egui::ComboBox::from_id_salt("am_sync_range")
                    .selected_text(sync_range_label(cfg.sync_range))
                    .width(theme::tokens().field_sm)
                    .show_ui(ui, |ui| {
                        for v in SYNC_RANGES {
                            ui.selectable_value(&mut cfg.sync_range, v, sync_range_label(v));
                        }
                    })
            })
            .inner;
        super::a11y::combo(&range.response, tr("Sync range"), &sync_range_label(before.sync_range));
        range.response.on_hover_text(tr(
            "Tracks further apart in tempo are not synced: they are joined by a short crossfade",
        ));
        ui.add_enabled(cfg.sync, egui::Checkbox::new(&mut cfg.restore_tempo, tr("Restore tempo")))
            .on_hover_text(tr("Ease the new track back to its own tempo after the transition"));
        let start_text = match cfg.start {
            StartMode::Auto => tr("Start: at end − length").to_string(),
            StartMode::OutCue => tr("Start: at OUT cue (pad 8)").to_string(),
            StartMode::SecsBeforeEnd => {
                trf!("Start: {seconds} s before end", seconds = format!("{:.0}", cfg.start_secs))
            }
        };
        let start = egui::ComboBox::from_id_salt("am_start")
            .selected_text(start_text.clone())
            .width(1.25 * theme::tokens().field_sm)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut cfg.start, StartMode::Auto, tr("At end − length"));
                ui.selectable_value(&mut cfg.start, StartMode::OutCue, tr("At OUT cue (hot cue 8)"));
                ui.selectable_value(&mut cfg.start, StartMode::SecsBeforeEnd, tr("N seconds before end"));
            });
        super::a11y::combo(&start.response, tr("Transition start"), &start_text);
        ui.checkbox(&mut cfg.in_cue, tr("IN cue (hot cue 7)"))
            .on_hover_text(tr("Start the next track at its hot cue 7 instead of its mix-in point"));
        if cfg.start == StartMode::SecsBeforeEnd {
            ui.add(egui::DragValue::new(&mut cfg.start_secs).range(2.0..=120.0).suffix(" s"));
        }
        let refill = egui::ComboBox::from_id_salt("am_refill")
            .selected_text(refill_label(cfg.refill))
            .width(1.25 * theme::tokens().field_sm)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut cfg.refill, Refill::Off, tr("Stop after the last track"));
                ui.selectable_value(&mut cfg.refill, Refill::Repeat, tr("Repeat the track list"));
                ui.selectable_value(&mut cfg.refill, Refill::Shuffle, tr("Shuffle the track list"));
                ui.selectable_value(
                    &mut cfg.refill,
                    Refill::Smart,
                    tr("Pick matching tracks (key, tempo, energy, not played lately)"),
                );
            });
        super::a11y::combo(
            &refill.response,
            tr("When the automix playlist is empty"),
            refill_label(before.refill),
        );
        if cfg.refill != Refill::Off {
            let source = egui::ComboBox::from_id_salt("am_source")
                .selected_text(source_label(cfg.source))
                .width(1.25 * theme::tokens().field_sm)
                .show_ui(ui, |ui| {
                    for s in [RefillSource::View, RefillSource::Library] {
                        ui.selectable_value(&mut cfg.source, s, source_label(s));
                    }
                });
            super::a11y::combo(&source.response, tr("Refill source"), source_label(before.source));
        }
    });
    super::dispatch::set_changed(app, "automix", &before, &cfg);
}

/// The switch, skip and clear, always in view.
fn controls(app: &mut DjCraftApp, ui: &mut egui::Ui) {
    let on = app.config.automix.enabled;
    ui.horizontal(|ui| {
        let label = if on { tr("● Automix ON") } else { tr("○ Automix off") };
        let r = ui
            .selectable_label(on, RichText::new(label).strong())
            .on_hover_text(tr("Mix the automix playlist on decks A and B"));
        app.view.a11y.region_entry(super::a11y::Region::Automix, r.id);
        if r.clicked() {
            app.run("automix.toggle", json!({"on": !on}));
        }
        if ui
            .add_enabled(on, egui::Button::new(tr("⏭ Skip now")))
            .on_hover_text(tr("Start the transition to the next track right away"))
            .clicked()
        {
            app.run("automix.skip", json!({}));
        }
        let clear = ui.add_enabled(!app.queue.rows.is_empty(), egui::Button::new(tr("Clear")));
        super::a11y::button(&clear, tr("Clear the automix playlist"));
        if clear.clicked() {
            app.run("queue.clear", json!({}));
        }
    });
    let status = msg(&app.automix_status());
    let color = if on { theme::tokens().automix_active } else { theme::tokens().dim };
    ui.add(egui::Label::new(RichText::new(status).small().color(color)).truncate());
}

/// "Automix this list": the tracks the library shows, in order or shuffled.
fn from_library(app: &mut DjCraftApp, ui: &mut egui::Ui) {
    let view = !app.browser.rows.is_empty();
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(view, egui::Button::new(tr("▶ Automix the list in view")))
            .on_hover_text(tr("Replace the automix playlist with the tracks the library shows and start"))
            .clicked()
        {
            app.run("automix.start_list", json!({}));
        }
        if ui
            .add_enabled(view, egui::Button::new(tr("🔀 Shuffle and automix")))
            .on_hover_text(tr(
                "Replace the automix playlist with the tracks the library shows, shuffled, and start",
            ))
            .clicked()
        {
            app.run("automix.start_list", json!({"shuffle": true}));
        }
    });
}

/// The panel. A library track dropped anywhere on it joins the playlist: before the row it is
/// dropped on, else at the end.
pub fn panel(app: &mut DjCraftApp, ui: &mut egui::Ui) {
    let t = theme::tokens();
    let area = ui.max_rect();
    let over = ui.interact(area, ui.id().with("automix-drop"), Sense::hover());
    controls(app, ui);
    let out = egui::ScrollArea::vertical().id_salt("queue_rows").auto_shrink([false, false]).show(ui, |ui| {
        // Why: sync decisions, mix points, refill (rule 15).
        for line in app.automix_details() {
            ui.label(RichText::new(msg(&line)).small().color(t.dim));
        }
        egui::CollapsingHeader::new(tr("Transition options")).id_salt("automix_options").show(ui, |ui| {
            options(app, ui);
        });
        from_library(app, ui);
        ui.label(
            RichText::new(trnf!(
                app.queue.rows.len(),
                "{n} track, {time}",
                "{n} tracks, {time}",
                time = fmt_time_short(app.queue.total_secs())
            ))
            .small()
            .color(t.dim),
        );
        playlist(app, ui);
    });
    super::a11y::scroll_area(ui.ctx(), &out, tr("Automix playlist"));
    if over.dnd_hover_payload::<i64>().is_some() {
        ui.painter().rect_stroke(
            area,
            egui::CornerRadius::same(t.radius_md),
            egui::Stroke::new(t.stroke_medium, t.accent),
            egui::StrokeKind::Inside,
        );
    }
    // The rows took theirs already.
    if let Some(id) = dropped::<i64>(&over) {
        app.run("queue.add", json!({"track_id": *id}));
    }
}

/// The playlist's rows: two lines each (title; artist, tempo, key, time) and their buttons.
fn playlist(app: &mut DjCraftApp, ui: &mut egui::Ui) {
    let t = theme::tokens();
    let row_h = 1.5 * t.list_row;
    let rows = app.queue.rows.clone();
    let btn = t.list_row;
    let mut remove: Option<usize> = None;
    let mut mv: Option<(usize, usize)> = None;
    let mut load: Option<(usize, usize)> = None;
    let mut insert: Option<(usize, i64)> = None;
    let n = rows.len();

    for (i, row) in rows.iter().enumerate() {
        let (rect, resp) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), row_h), Sense::click_and_drag());
        let painter = ui.painter();
        painter.rect_filled(rect, egui::CornerRadius::ZERO, if i % 2 == 0 { t.striped } else { t.panel });
        if i == 0 {
            // What plays next.
            painter.rect_filled(
                egui::Rect::from_min_size(rect.min, egui::vec2(t.space_tight, row_h)),
                egui::CornerRadius::ZERO,
                t.accent,
            );
        }
        let bpm = row.bpm.map(|b| format!("{b:.1}")).unwrap_or_else(|| "–".into());
        let time = fmt_time_short(row.duration_secs);
        let position = format!("{}", i + 1);
        let buttons_x = rect.right() - 3.0 * btn - t.space_sm;
        let text_x = rect.left() + t.space_md + t.col_xs;
        let (line1, line2) = (rect.top() + 0.3 * row_h, rect.top() + 0.72 * row_h);
        painter.text(
            egui::pos2(rect.left() + t.space_md, rect.center().y),
            egui::Align2::LEFT_CENTER,
            &position,
            theme::font(t.font_list),
            t.dim,
        );
        // Tempo, key and time stay whole at the right of the second line; the texts give way.
        let facts = painter.text(
            egui::pos2(buttons_x - t.space_md, line2),
            egui::Align2::RIGHT_CENTER,
            format!("{bpm}  {}  {time}", row.camelot()),
            theme::font(t.font_small),
            t.text,
        );
        let clip = |right: f32| {
            egui::Rect::from_min_max(
                egui::pos2(text_x, rect.top()),
                egui::pos2(right.max(text_x), rect.bottom()),
            )
            .intersect(ui.clip_rect())
        };
        painter.with_clip_rect(clip(buttons_x - t.space_md)).text(
            egui::pos2(text_x, line1),
            egui::Align2::LEFT_CENTER,
            &row.title,
            theme::font(t.font_list),
            t.text,
        );
        painter.with_clip_rect(clip(facts.left() - t.space_md)).text(
            egui::pos2(text_x, line2),
            egui::Align2::LEFT_CENTER,
            &row.artist,
            theme::font(t.font_small),
            t.dim,
        );
        // Accessibility: each row is a table row with its cells; its buttons say which track.
        let cell = |l: f32, r: f32, y0: f32, y1: f32| {
            egui::Rect::from_min_max(egui::pos2(l, y0), egui::pos2(r.max(l), y1))
        };
        let mid = rect.center().y;
        let cells: Vec<(String, String, egui::Rect)> = [
            (tr("Position"), position, cell(rect.left(), text_x, rect.top(), rect.bottom())),
            (tr("Title"), row.title.clone(), cell(text_x, buttons_x, rect.top(), mid)),
            (tr("Artist"), row.artist.clone(), cell(text_x, facts.left(), mid, rect.bottom())),
            (tr("BPM"), bpm, facts),
            (tr("Key"), row.camelot(), facts),
            (tr("Time"), time, facts),
        ]
        .into_iter()
        .map(|(column, value, r)| (column.to_string(), value, r))
        .collect();
        let row_name = trf!("{n}. {title}, {artist}", n = i + 1, title = row.title, artist = row.artist);
        super::a11y::table::row(&resp, i, false, &row_name, &cells);
        super::a11y::describe(&resp, tr("Enter: load to the focused deck · Shift+F10: menu"));
        if resp.has_focus() && ui.input(|inp| inp.key_pressed(egui::Key::Enter)) {
            load = Some((i, app.focused_deck.min(1)));
        }
        let mut b = 0.0;
        let mut button = |ui: &mut egui::Ui, label: &str, tip: &str, enabled: bool| -> bool {
            let at = egui::pos2(buttons_x + b, rect.center().y - btn / 2.0);
            b += btn;
            let r = egui::Rect::from_min_size(at, egui::vec2(btn, btn));
            let sense = if enabled { Sense::click() } else { Sense::hover() };
            let resp =
                ui.put(r, egui::Button::new(RichText::new(label).small()).small().frame(false).sense(sense));
            super::a11y::button(&resp, &trf!("{action}: {title}", action = tip, title = row.title));
            resp.on_hover_text(tip).clicked() && enabled
        };
        if button(ui, "↑", tr("Move up"), i > 0) {
            mv = Some((i, i - 1));
        }
        if button(ui, "↓", tr("Move down"), i + 1 < n) {
            mv = Some((i, i + 1));
        }
        if button(ui, "×", tr("Remove from the automix playlist"), true) {
            remove = Some(i);
        }

        resp.dnd_set_drag_payload(QueueDrag(i));
        if resp.double_clicked() {
            load = Some((i, app.focused_deck.min(1)));
        }
        if resp.dnd_hover_payload::<QueueDrag>().is_some() || resp.dnd_hover_payload::<i64>().is_some() {
            ui.painter().hline(rect.x_range(), rect.top(), egui::Stroke::new(t.stroke_medium, t.accent));
        }
        if let Some(from) = dropped::<QueueDrag>(&resp) {
            mv = Some((from.0, i));
        } else if let Some(id) = dropped::<i64>(&resp) {
            insert = Some((i, *id));
        }
        super::a11y::context_menu(ui, &resp, &mut |ui| {
            if ui.button(tr("Load to deck A")).clicked() {
                load = Some((i, 0));
                ui.close_menu();
            }
            if ui.button(tr("Load to deck B")).clicked() {
                load = Some((i, 1));
                ui.close_menu();
            }
            if ui.button(tr("Move to front")).clicked() {
                mv = Some((i, 0));
                ui.close_menu();
            }
            if ui.button(tr("Remove")).clicked() {
                remove = Some(i);
                ui.close_menu();
            }
        });
    }
    // The end of the list: rows dropped here go last (library tracks: `panel` appends them).
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), t.list_row + t.space_xs), Sense::hover());
    let active = resp.dnd_hover_payload::<QueueDrag>().is_some() || resp.dnd_hover_payload::<i64>().is_some();
    ui.painter().rect_stroke(
        rect.shrink(t.stroke_thin),
        egui::CornerRadius::same(t.radius_md),
        egui::Stroke::new(t.stroke_thin, if active { t.accent } else { t.border }),
        egui::StrokeKind::Inside,
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        tr("Drag tracks here from the library"),
        theme::font(t.font_body),
        t.dim,
    );
    if let Some(from) = dropped::<QueueDrag>(&resp) {
        mv = Some((from.0, usize::MAX));
    }

    if let Some((i, d)) = load {
        app.run("queue.load", json!({"index": i + 1, "deck": d + 1}));
    } else if let Some(i) = remove {
        app.run("queue.remove", json!({"index": i + 1}));
    } else if let Some((from, to)) = mv {
        // `usize::MAX` means "to the end".
        app.run("queue.move", json!({"from": from + 1, "to": to.saturating_add(1).min(1_000_000)}));
    } else if let Some((i, id)) = insert {
        app.run("queue.insert", json!({"index": i + 1, "track_id": id}));
    }
}
