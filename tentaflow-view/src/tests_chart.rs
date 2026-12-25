// =============================================================================
// File: tentaflow-view/src/tests_chart.rs
// Purpose: Charts read and used the way a person does: by what stands on the
//          screen, with the pointer and with the keyboard.
// =============================================================================

use std::rc::Rc;

use crate::chart::flame::{Flame, FlameMsg, Frame};
use crate::chart::heat::{Heat, HeatMsg};
use crate::chart::outline;
use crate::chart::scale::{moments, Scale};
use crate::chart::shares::{percents, Shares};
use crate::chart::small::{gauge, spark};
use crate::chart::spans::{Span, Spans, SpansMsg};
use crate::chart::{Chart, ChartMsg, Plot, Shape};
use crate::data::{Answer, Can, Change, Facets, Field, FieldKind, Id, Memory, Page, Query, Record, Reply, Source, Ticket, Tone, Value};
use crate::node::{Event, Key, On, Phase, Str};
use crate::paper::{Desk, Paper};
use crate::{Live, Locale, Node};

fn number(unit: &str, decimals: u8) -> Field {
    Field::new("n", "Liczba", FieldKind::Number { decimals, unit: unit.into() })
}

fn some(values: &[f64]) -> Vec<Option<f64>> {
    values.iter().copied().map(Some).collect()
}

fn names(names: &[&str]) -> Vec<Value> {
    names.iter().map(|name| Value::Text((*name).into())).collect()
}

fn week(shape: Shape) -> Plot {
    Plot::new(shape, Field::new("day", "Dzień", FieldKind::Text), number("badanie|badania|badań", 0)).at(names(&["pon", "wt", "śr", "czw"])).series("ct", "Tomografia", some(&[120.0, 142.0, 138.0, 160.0])).series("mr", "Rezonans", vec![Some(80.0), None, Some(90.0), Some(95.0)])
}

fn desk(plot: Plot) -> Desk<Chart> {
    let mut desk = Desk::new(Chart::new(plot, Locale::new("pl")));
    desk.send(ChartMsg::Size(400.0));
    desk
}

fn plot_of(desk: &Desk<Chart>) -> u32 {
    desk.live.find(&Key::from("plot")).expect("the plot")
}

fn point(desk: &mut Desk<Chart>, x: f64) {
    let plot = plot_of(desk);
    desk.event(plot, On::Move, Event { in_x: x, width: 400.0, phase: Phase::Move, ..Event::default() });
}

fn paper(node: Node<()>) -> Paper {
    let mut paper = Paper::default();
    Live::default().show(node, &mut paper);
    paper
}

/// The heights of bars in one series, from left to right.
fn bars(desk: &Desk<Chart>, tone: &str) -> Vec<(f64, f64, f64)> {
    let place = |id: u32, slot: &str| desk.paper.place(id, slot);
    desk.paper.having("tv-rod").into_iter().filter(|id| desk.paper.attr(*id, "data-tone") == tone).map(|id| (place(id, "x").round(), place(id, "y").round(), place(id, "h").round())).collect()
}

// ---- the scale ------------------------------------------------------------------

#[test]
fn a_scale_has_round_ends_around_the_values() {
    let scale = |field: &Field, from, to| {
        let scale = Scale::around(field, from, to, 4);
        (scale.from, scale.to, scale.step)
    };
    assert_eq!(scale(&number("", 0), 0.0, 160.0), (0.0, 200.0, 50.0));
    assert_eq!(scale(&number("", 0), 0.0, 200.0), (0.0, 200.0, 50.0));
    assert_eq!(scale(&number("", 0), 0.0, 2.0), (0.0, 2.0, 1.0));
    assert_eq!(scale(&number("", 0), 0.0, 0.0), (0.0, 1.0, 1.0));
    assert_eq!(scale(&number("", 2), 0.0, 0.31), (0.0, 0.4, 0.1));
    assert_eq!(scale(&number("", 0), -30.0, 70.0), (-50.0, 75.0, 25.0));
    // Time is read by the clock: a quarter of an hour, not 1000 seconds.
    assert_eq!(scale(&Field::new("t", "", FieldKind::Length), 0.0, 3000e3), (0.0, 3600e3, 900e3));
}

#[test]
fn moments_are_round_for_the_person_who_reads_them() {
    // Two hours east of the clock of the server.
    let locale = Locale::new("pl").clock(|_| 120);
    let read = |text: &str| locale.read_time(text).expect("a time") as f64;
    let says = |from: &str, to: &str, most| moments(&locale, read(from), read(to), most).into_iter().map(|(_, name)| name).collect::<Vec<_>>();
    assert_eq!(says("2026-12-23 22:40", "2026-12-24 08:10", 5), ["24 gru", "02:00", "04:00", "06:00", "08:00"]);
    assert_eq!(says("2026-12-24 08:05", "2026-12-24 08:35", 6), ["08:05", "08:10", "08:15", "08:20", "08:25", "08:30", "08:35"]);
    assert_eq!(says("2026-12-20", "2026-12-24", 6), ["20 gru", "21 gru", "22 gru", "23 gru", "24 gru"]);
    assert_eq!(says("2026-08-27", "2027-02-10", 8), ["wrz", "paź", "lis", "gru", "2027", "lut"]);
    // Weeks begin on a Monday.
    assert_eq!(says("2026-12-01", "2026-12-29", 5), ["7 gru", "14 gru", "21 gru", "28 gru"]);
}

#[test]
fn the_day_with_twenty_five_hours_has_one_mark_for_every_hour() {
    // Clocks go back on 25 October 2026 at 01:00 UTC.
    let turn = 1_792_890_000_000i64;
    let locale = Locale::new("pl").clock(move |ms| if ms < turn { 120 } else { 60 });
    let from = locale.midnight(locale.day_of(turn));
    assert_eq!(locale.day_and_clock(from), ("2026-10-25".into(), "00:00".into()));
    let next = locale.midnight(locale.day_of(turn) + 1);
    assert_eq!((next - from) / 3_600_000, 25);
    assert_eq!(moments(&locale, from as f64, next as f64, 30).len(), 26);
}

// ---- outlines -------------------------------------------------------------------

#[test]
fn a_line_never_goes_beyond_what_was_measured() {
    let spots = [(0.0, 100.0), (10.0, 20.0), (20.0, 20.0), (30.0, 90.0), (40.0, 10.0)];
    let path = outline::line(&spots.map(Some));
    let numbers: Vec<f64> = path.split(['M', 'C', ' ']).filter(|part| !part.is_empty()).map(|part| part.parse().expect("a number")).collect();
    let heights: Vec<f64> = numbers.iter().skip(1).step_by(2).copied().collect();
    assert!(heights.iter().all(|y| (10.0..=100.0).contains(y)), "{path}");
    // Between two equal points it is straight.
    assert!(path.contains("20.0 20.0"), "{path}");
}

#[test]
fn a_missing_number_is_a_gap() {
    let spots = [Some((0.0, 1.0)), Some((1.0, 2.0)), None, Some((3.0, 4.0)), None, Some((5.0, 1.0)), Some((6.0, 1.0))];
    assert_eq!(outline::line(&spots).matches('M').count(), 3);
    // One point alone is a dot, and has nothing under it.
    assert!(outline::line(&spots).contains("M3.0 4.0h0.1"));
    assert_eq!(outline::area(&spots, &[9.0; 7]).matches('Z').count(), 2);
}

// ---- the chart ------------------------------------------------------------------

#[test]
fn the_pointer_shows_the_numbers_of_the_nearest_place() {
    let mut desk = desk(week(Shape::Line));
    assert!(desk.paper.having("tv-read").is_empty());
    point(&mut desk, 130.0);
    assert_eq!(desk.words("tv-read"), ["wt Tomografia 142 badania Rezonans brak danych"]);
    // What was not measured has no dot.
    assert_eq!(desk.paper.having("tv-chart__spot").len(), 1);
    point(&mut desk, 399.0);
    assert_eq!(desk.words("tv-read__title"), ["czw"]);
    assert!(desk.paper.has(desk.paper.having("tv-chart__card")[0], "is-left"), "the card would stand beyond the edge");
    let plot = plot_of(&desk);
    desk.event(plot, On::Move, Event { phase: Phase::Cancel, ..Event::default() });
    assert!(desk.paper.having("tv-read").is_empty());
}

#[test]
fn a_finger_that_is_gone_leaves_the_numbers_for_a_while() {
    let mut desk = desk(week(Shape::Bars));
    let plot = plot_of(&desk);
    let touch = |desk: &mut Desk<Chart>, phase| desk.event(plot, On::Move, Event { in_x: 30.0, touch: true, phase, ..Event::default() });
    touch(&mut desk, Phase::Move);
    touch(&mut desk, Phase::Cancel);
    assert_eq!(desk.words("tv-read__title"), ["pon"]);
    // Touched again before the time: the first clock does not take it away.
    touch(&mut desk, Phase::Move);
    desk.wait();
    assert_eq!(desk.words("tv-read__title"), ["pon"]);
    touch(&mut desk, Phase::Cancel);
    desk.wait();
    assert!(desk.paper.having("tv-read").is_empty());
}

#[test]
fn the_keyboard_walks_and_what_it_finds_is_read_out() {
    let mut desk = desk(week(Shape::Line));
    let plot = plot_of(&desk);
    let key = |desk: &mut Desk<Chart>, name: &str| desk.event(plot, On::Key, Event { text: name.into(), ..Event::default() });
    key(&mut desk, "ArrowRight");
    key(&mut desk, "ArrowRight");
    assert_eq!(desk.words("tv-aloud"), ["wt: Tomografia 142 badania, Rezonans brak danych"]);
    key(&mut desk, "End");
    key(&mut desk, "ArrowRight");
    assert_eq!(desk.words("tv-aloud"), ["czw: Tomografia 160 badań, Rezonans 95 badań"]);
    key(&mut desk, "Escape");
    assert_eq!(desk.words("tv-aloud"), [""]);
    // The pointer is quiet.
    point(&mut desk, 10.0);
    assert_eq!(desk.words("tv-aloud"), [""]);
}

#[test]
fn a_hidden_series_changes_the_scale_but_not_the_colour_of_the_other() {
    let mut desk = desk(week(Shape::Line));
    assert_eq!(desk.words("tv-chart__y"), ["0 50 100 150 200"]);
    let first = desk.says("tv-legend__one", "Tomografia");
    desk.press(first);
    assert_eq!(desk.words("tv-chart__y"), ["80 85 90 95"]);
    let lines = desk.paper.having("tv-line-of");
    assert_eq!(lines.len(), 1);
    assert_eq!(desk.paper.attr(lines[0], "data-tone"), "data-2");
    // The last one stays: an empty chart would say that there is nothing.
    let last = desk.says("tv-legend__one", "Rezonans");
    desk.press(last);
    assert_eq!(desk.paper.having("tv-line-of").len(), 1);
    desk.press(first);
    assert_eq!(desk.paper.having("tv-line-of").len(), 2);
}

#[test]
fn stacked_bars_stand_on_each_other_with_a_space_between() {
    let mut desk = desk(week(Shape::Bars).stacked());
    let (lower, upper) = (bars(&desk, "data-1"), bars(&desk, "data-2"));
    // 180 pixels are 300 studies; the first heap is 120 and 80.
    assert_eq!(lower[0], (38.0, 108.0, 72.0));
    assert_eq!(upper[0], (38.0, 60.0, 46.0));
    // Nothing on the second day, so the lower one has the round end.
    assert_eq!(upper.len(), 3);
    let ends = desk.paper.having("is-end");
    assert_eq!(ends.len(), 4);
    point(&mut desk, 30.0);
    assert_eq!(desk.words("tv-read"), ["pon Tomografia 120 badań Rezonans 80 badań Razem 200 badań"]);
}

#[test]
fn bars_under_zero_hang_from_it() {
    let plot = Plot::new(Shape::Bars, Field::new("day", "Dzień", FieldKind::Text), number("", 0)).at(names(&["a", "b"])).series("x", "Zmiana", some(&[-40.0, 60.0]));
    let desk = desk(plot.high(100.0));
    // From -50 to 100: nothing is two thirds of the way down.
    let all = bars(&desk, "data-1");
    assert_eq!((all[0].1, all[0].2), (67.0, 27.0));
    assert_eq!((all[1].1, all[1].2), (27.0, 40.0));
}

#[test]
fn bars_lie_down_when_a_name_would_have_to_be_left_out() {
    let plot = || Plot::new(Shape::Bars, Field::new("ward", "Oddział", FieldKind::Text), number("łóżko|łóżka|łóżek", 0)).at(names(&["Anestezjologia", "Kardiologia", "Neurochirurgia", "Ortopedia", "Onkologia", "Pediatria"])).series("a", "Zajęte", some(&[28.0, 31.0, 40.0, 19.0, 12.0, 24.0]));
    let mut desk = desk(plot());
    assert_eq!(desk.words("tv-rank__name").len(), 6);
    assert_eq!(desk.words("tv-rank__value")[2], "40");
    // With more room they stand up.
    desk.send(ChartMsg::Size(900.0));
    assert!(desk.paper.having("tv-rank").is_empty());
    assert_eq!(desk.words("tv-chart__name").len(), 6);
}

#[test]
fn the_same_numbers_can_be_read_as_a_table() {
    let mut desk = desk(week(Shape::Line));
    let show = *desk.paper.having("tv-btn").last().expect("the button");
    assert_eq!(desk.paper.attr(show, "aria-label"), "Tabela");
    desk.press(show);
    assert_eq!(desk.words("tv-numbers__row"), ["Dzień Tomografia Rezonans", "pon 120 badań 80 badań", "wt 142 badania brak danych", "śr 138 badań 90 badań", "czw 160 badań 95 badań"]);
}

#[test]
fn what_is_beyond_the_colours_is_one_part() {
    let mut plot = Plot::new(Shape::Bars, Field::new("day", "", FieldKind::Text), number("", 0)).at(names(&["a"]));
    for at in 1..=8 {
        plot = plot.series(&at.to_string(), &format!("s{at}"), [Some(f64::from(at))]);
    }
    let desk = desk(plot.stacked());
    assert_eq!(desk.words("tv-legend__one"), ["s1", "s2", "s3", "s4", "Pozostałe"]);
    assert_eq!(desk.paper.attr(desk.says("tv-legend__one", "Pozostałe"), "data-tone"), "plain");
    // 5 + 6 + 7 + 8, so the whole is still 36.
    let high: f64 = desk.paper.having("tv-rod").into_iter().map(|id| desk.paper.place(id, "h")).sum::<f64>() + 4.0 * 2.0;
    assert!((high - 36.0 / 40.0 * 180.0).abs() < 0.1, "{high}");
}

#[test]
fn a_live_chart_moves_with_the_time_and_keeps_its_scale() {
    let from = 1_000_000.0;
    let plot = Plot::new(Shape::Line, Field::new("at", "Czas", FieldKind::Time { clock: true }), number("", 0)).live(10_000.0).at((0..12).map(|at| Value::Time((from + 1000.0 * f64::from(at)) as i64))).series("a", "Zapytania", (0..12).map(|_| Some(50.0)));
    let mut desk = desk(plot);
    let moves = |desk: &Desk<Chart>| desk.paper.place(desk.paper.having("tv-chart__moves")[0], "x");
    assert_eq!(moves(&desk), -40.0);
    assert_eq!(desk.words("tv-chart__x"), ["teraz \u{2212}2 s \u{2212}4 s \u{2212}6 s \u{2212}8 s \u{2212}10 s"]);
    point(&mut desk, 399.0);
    assert_eq!(desk.words("tv-read__title"), ["00:16:51"]);
    let scale = desk.words("tv-chart__y");
    for at in 0..40 {
        desk.send(ChartMsg::Add { at: from + 12_000.0 + 1000.0 * f64::from(at), values: vec![Some(50.0 + f64::from(at % 3))] });
    }
    assert_eq!(moves(&desk), -40.0 * 41.0);
    // The chosen moment goes away to the left with its number, and is gone.
    assert!(desk.paper.having("tv-read").is_empty());
    assert_eq!(desk.words("tv-chart__y"), scale);
    desk.send(ChartMsg::Add { at: from + 52_000.0, values: vec![Some(900.0)] });
    assert_ne!(desk.words("tv-chart__y"), scale);
    // Old numbers are not kept.
    let line = desk.paper.having("tv-line-of")[0];
    assert!(desk.paper.words_of_place(line, "shape").matches('C').count() < 13);
}

/// A server that answers later.
struct Far;

impl Source for Far {
    fn fields(&self) -> Rc<[Field]> {
        Rc::new([Field::new("day", "Dzień", FieldKind::Text), number("", 0)])
    }
    fn can(&self) -> Can {
        Can::default()
    }
    fn load(&self, _: &Query, _: Ticket) -> Reply<Page> {
        Reply::Later
    }
    fn facets(&self, _: &str, _: &Query, _: Ticket) -> Reply<Option<Facets>> {
        Reply::Now(None)
    }
    fn apply(&self, _: &Change, _: Ticket) -> Reply<Result<Vec<Rc<Record>>, Str>> {
        Reply::Later
    }
}

fn page(value: f64) -> Answer {
    Answer::Page(Page { rows: vec![Rc::new(Record::new(Id::Number(1), vec![Value::Text("pon".into()), Value::Number(value)]))], total: 1, sums: Vec::new() })
}

#[test]
fn a_chart_reads_the_source_a_grid_would_take() {
    let mut beds = Memory::new(vec![Field::new("ward", "Oddział", FieldKind::Text), Field { id: "taken".into(), label: "Zajęte".into(), ..number("", 0) }, Field { id: "dose".into(), label: "Dawka".into(), ..number("mGy", 1) }]);
    beds.push(Id::Number(1), vec![Value::Text("K1".into()), Value::Number(28.0), Value::Number(3.0)]);
    beds.push(Id::Number(2), vec![Value::Text("K2".into()), Value::Missing, Value::Number(4.0)]);
    // Another unit does not belong on the same scale.
    let mut desk = Desk::new(Chart::of(Rc::new(beds), Shape::Bars, "ward", &["taken", "dose"], Locale::new("pl")));
    desk.send(ChartMsg::Size(400.0));
    assert_eq!(desk.words("tv-legend__what"), ["Zajęte"]);
    assert_eq!(desk.paper.having("tv-rod").len(), 1);
    assert_eq!(desk.words("tv-chart__x"), ["K1 K2"]);
}

#[test]
fn a_late_answer_is_waited_for_and_an_old_one_is_dropped() {
    let mut desk = Desk::new(Chart::of(Rc::new(Far), Shape::Bars, "day", &["n"], Locale::new("pl")));
    desk.send(ChartMsg::Size(400.0));
    assert_eq!(desk.paper.having("tv-spin").len(), 1);
    desk.send(ChartMsg::Data(Ticket(2), Answer::Changed));
    desk.send(ChartMsg::Data(Ticket(1), page(5.0)));
    assert_eq!(desk.paper.having("tv-spin").len(), 1, "the answer to the first question is not the answer to the second");
    desk.send(ChartMsg::Data(Ticket(2), page(7.0)));
    assert!(desk.paper.having("tv-spin").is_empty());
    point(&mut desk, 10.0);
    assert_eq!(desk.words("tv-read"), ["pon Liczba 7"]);
}

#[test]
fn a_chart_whose_rows_do_not_come_can_ask_again() {
    let mut desk = Desk::new(Chart::of(Rc::new(Far), Shape::Bars, "day", &["n"], Locale::new("pl")));
    desk.send(ChartMsg::Size(400.0));
    desk.send(ChartMsg::Data(Ticket(1), Answer::Refused("Serwer nie odpowiada.".into())));
    assert_eq!((desk.words("tv-nothing__title"), desk.words("tv-nothing__says")), (vec!["Nie udało się wczytać".to_owned()], vec!["Serwer nie odpowiada.".to_owned()]));
    desk.press(desk.says("tv-btn", "Spróbuj ponownie"));
    assert_eq!(desk.paper.having("tv-spin").len(), 1);
    desk.send(ChartMsg::Data(Ticket(2), page(7.0)));
    // What is drawn stays when it cannot be read again.
    desk.send(ChartMsg::Data(Ticket(0), Answer::Changed));
    desk.send(ChartMsg::Data(Ticket(3), Answer::Refused("Serwer nie odpowiada.".into())));
    assert_eq!(desk.paper.having("tv-rod").len(), 1);
    assert_eq!(desk.news.last().map(|says| &**says), Some("Nie udało się wczytać"));
}

#[test]
fn an_empty_chart_says_so() {
    let desk = desk(Plot::new(Shape::Line, Field::new("day", "", FieldKind::Text), number("", 0)));
    assert_eq!(desk.words("tv-chart__none"), ["brak danych"]);
    // A scale without a number would only be made up.
    assert_eq!(desk.words("tv-chart__y"), [""]);
}

// ---- the others -----------------------------------------------------------------

#[test]
fn percents_add_up_to_a_hundred() {
    assert_eq!(percents(&[1.0, 1.0, 1.0]), [34, 33, 33]);
    assert_eq!(percents(&[815.0, 481.0, 412.0, 264.0]), [41, 25, 21, 13]);
    assert_eq!(percents(&[0.0, 0.0]), [0, 0]);
}

#[test]
fn a_part_under_the_pointer_is_told_in_the_middle() {
    let parts = [("ct", 54.0), ("mr", 31.0), ("xr", 15.0), ("us", 0.0)].map(|(id, value)| (Str::from(id), Str::from(id), value)).to_vec();
    let mut desk = Desk::new(Shares::new(number("badanie|badania|badań", 0), parts, Locale::new("pl")).opens());
    assert_eq!(desk.words("tv-ring__in"), ["100 Razem"]);
    // Nothing of something is not a part of it.
    assert_eq!(desk.words("tv-share"), ["ct 54 badania 54%", "mr 31 badań 31%", "xr 15 badań 15%"]);
    let arc = desk.paper.having("tv-ring__part")[1];
    desk.event(arc, On::Hover, Event { phase: Phase::Start, ..Event::default() });
    assert_eq!(desk.words("tv-ring__in"), ["31 mr"]);
    let row = desk.paper.having("tv-share")[1];
    desk.press(row);
    assert_eq!(desk.told, ["open"]);
}

#[test]
fn a_gauge_takes_the_colour_of_the_last_limit_it_passed() {
    let tone = |share: f64| {
        let paper = paper(gauge(share, "x", "miejsce", &[(0.8, Tone::Warn), (0.95, Tone::Bad)]));
        paper.attr(paper.having("tv-gauge")[0], "data-tone").to_owned()
    };
    assert_eq!([tone(0.2), tone(0.8), tone(1.4)], ["accent", "warn", "bad"]);
}

#[test]
fn a_small_line_without_change_is_in_the_middle() {
    let line = |values: &[f64]| {
        let paper = paper(spark(&some(values), Tone::Accent, "x"));
        paper.words_of_place(paper.having("tv-line-of")[0], "shape").to_owned()
    };
    assert!(line(&[5.0, 5.0]).starts_with("M0.0 14.0"));
    assert!(line(&[0.0, 1.0]).starts_with("M0.0 25.0"));
}

#[test]
fn squares_are_as_strong_as_their_numbers() {
    let heat = Heat::new(vec!["pon".into(), "wt".into()], vec!["8".into(), "9".into(), "10".into()], number("", 0), vec![vec![Some(0.0), Some(1.0), Some(50.0)], vec![None, Some(26.0), Some(20.0)]], Locale::new("pl"));
    let mut desk = Desk::new(heat);
    let field = desk.live.find(&Key::from("cells")).expect("the field");
    let steps: Vec<String> = desk.paper.inside(field).into_iter().skip(1).map(|id| desk.paper.attr(id, "data-step").to_owned()).collect();
    assert_eq!(steps, ["0", "1", "5", "none", "3", "2"]);
    desk.event(field, On::Move, Event { in_x: 299.0, in_y: 30.0, width: 300.0, height: 40.0, phase: Phase::Move, ..Event::default() });
    assert_eq!(desk.words("tv-read"), ["wt, 10 20"]);
    desk.send(HeatMsg::Step(-1, 1));
    assert_eq!(desk.words("tv-aloud"), ["pon, 10: 50"]);
}

#[test]
fn things_that_went_on_together_are_one_over_the_other() {
    let spans = vec![
        Span::new("a", 0, "Plan", 0.0, 1000.0, Tone::Data(1)),
        Span::new("b", 1, "Zapytanie", 1000.0, 3000.0, Tone::Data(2)),
        Span::new("c", 1, "Słownik", 1500.0, 2000.0, Tone::Data(2)),
        Span::new("d", 1, "Zapis", 3000.0, 4000.0, Tone::Bad),
        Span::new("e", 0, "Odpowiedź", 1000.0, 4000.0, Tone::Data(1)).goes_on(),
    ];
    let mut desk = Desk::new(Spans::new(&["Model", "Narzędzia"], spans, Locale::new("pl")).turns(&[(0.0, "Pytanie")]));
    desk.send(SpansMsg::Size(400.0));
    let at = |desk: &Desk<Spans>, id: &str| {
        let node = desk.live.find(&Key::from(id)).unwrap_or_else(|| panic!("no span {id}"));
        (desk.paper.place(node, "x"), desk.paper.place(node, "y"), desk.paper.place(node, "w"))
    };
    assert_eq!(at(&desk, "b"), (100.0, 44.0, 200.0));
    assert_eq!(at(&desk, "c"), (150.0, 68.0, 50.0));
    assert_eq!(at(&desk, "d").1, 44.0, "the first row is free again");
    // Closer: the middle half, twice as wide.
    desk.send(SpansMsg::Near(true));
    assert_eq!(at(&desk, "c"), (100.0, 68.0, 100.0));
    assert!(desk.live.find(&Key::from("a")).is_some(), "its edge can still be seen");
    // Step by step every part has the same width: 0, 1000, 1500, 2000, 3000, 4000.
    desk.send(SpansMsg::Even(true));
    assert_eq!(at(&desk, "b"), (80.0, 44.0, 240.0));
    desk.send(SpansMsg::Step(1));
    assert_eq!(desk.words("tv-read"), ["Plan trwało 1 s po czasie 0 ms"]);
    let answer = desk.live.find(&Key::from("e")).expect("the answer");
    desk.event(answer, On::Hover, Event { phase: Phase::Start, ..Event::default() });
    assert_eq!(desk.words("tv-read"), ["Odpowiedź trwało 3 s, jeszcze trwa po czasie 1 s"]);
    desk.press(answer);
    assert_eq!(desk.told, ["open"]);
}

#[test]
fn the_part_that_is_shown_is_dragged_and_stays_inside() {
    use crate::chart::spans::Grip;
    let mut desk = Desk::new(Spans::new(&["Model"], vec![Span::new("a", 0, "Plan", 0.0, 1000.0, Tone::Data(1))], Locale::new("pl")));
    desk.send(SpansMsg::Size(400.0));
    let shown = |desk: &Desk<Spans>| {
        let part = desk.live.find(&Key::from("part")).expect("the part");
        (desk.paper.words_of_place(part, "--from").to_owned(), desk.paper.words_of_place(part, "--long").to_owned())
    };
    let drag = |desk: &mut Desk<Spans>, grip, by| {
        desk.send(SpansMsg::Drag { grip, phase: Phase::Start, by: 0.0 });
        desk.send(SpansMsg::Drag { grip, phase: Phase::Move, by });
        desk.send(SpansMsg::Drag { grip, phase: Phase::End, by });
    };
    drag(&mut desk, Grip::To, -300.0);
    assert_eq!(shown(&desk), ("0.0000%".into(), "25.0000%".into()));
    drag(&mut desk, Grip::Whole, 100.0);
    assert_eq!(shown(&desk), ("25.0000%".into(), "25.0000%".into()));
    drag(&mut desk, Grip::Whole, 4000.0);
    assert_eq!(shown(&desk), ("75.0000%".into(), "25.0000%".into()));
    drag(&mut desk, Grip::From, 4000.0);
    assert_eq!(shown(&desk).1, "0.2500%", "it cannot be closed");
}

#[test]
fn what_was_called_hangs_under_what_called_it() {
    let took = |id: &str, name: &str, from: f64, to: f64| Span::new(id, 0, name, from, to, Tone::Data(1));
    // Two helpers at once, and each of them calls something in the same second.
    let spans = vec![
        took("run", "Agent", 0.0, 1000.0),
        took("one", "Pomocnik 1", 100.0, 600.0).under("run"),
        took("two", "Pomocnik 2", 200.0, 700.0).under("run"),
        took("ask", "Model", 300.0, 500.0).under("one").waits(50.0),
        took("sql", "Zapytanie", 300.0, 400.0).under("two"),
        took("late", "Zapis", 650.0, 900.0).under("run"),
    ];
    let mut desk = Desk::new(Spans::new(&[], spans, Locale::new("pl")).clock(0, 100_000.0).takes_wheel());
    desk.send(SpansMsg::Size(400.0));
    desk.does(|time, _| time.choose(Some("run")));
    let row = |desk: &Desk<Spans>, id: &str| {
        let node = desk.live.find(&Key::from(id)).unwrap_or_else(|| panic!("no span {id}"));
        (desk.paper.place(node, "y") / 22.0) as u32
    };
    assert_eq!(["run", "one", "ask", "two", "sql"].map(|id| row(&desk, id)), [0, 1, 2, 3, 4], "a helper keeps the rows under it");
    assert_eq!(row(&desk, "late"), 1, "the first helper has ended by then");

    // From a day away it came as close as the run, with a little room around it.
    let wide = |desk: &Desk<Spans>, id: &str| desk.paper.place(desk.live.find(&Key::from(id)).expect("a span"), "w");
    assert!(!desk.control.is_whole() && (330.0..400.0).contains(&wide(&desk, "run")), "{}", wide(&desk, "run"));
    let was = wide(&desk, "one");
    desk.does(|time, _| time.choose(Some("one")));
    assert_eq!(wide(&desk, "one"), was, "what is seen well stays where it is");
    // A second press gives it the whole width.
    let one = desk.live.find(&Key::from("one")).expect("a span");
    desk.press(one);
    assert!(wide(&desk, "one") > 350.0);
    assert_eq!((desk.told.as_slice(), desk.given.last().map(|own| own.1.as_str())), (&["open"][..], Some("one")));

    // A wheel comes closer around the pointer, and the field goes with the hand.
    let field = desk.paper.having("tv-spans__field")[0];
    desk.send(SpansMsg::Whole);
    desk.event(field, On::Zoom, Event { grow: 1.0, dy: 60.0, in_x: 0.0, ..Event::default() });
    let closer = wide(&desk, "run");
    desk.event(field, On::Zoom, Event { grow: 1.0, dy: 60.0, in_x: 0.0, ..Event::default() });
    assert!(wide(&desk, "run") > closer);
    let x = |desk: &Desk<Spans>| desk.paper.place(desk.live.find(&Key::from("run")).expect("a span"), "x");
    assert_eq!(x(&desk), 0.0, "what is under the pointer stays there");
    desk.send(SpansMsg::Pull { phase: Phase::Start, by: 0.0 });
    desk.send(SpansMsg::Pull { phase: Phase::Move, by: 50.0 });
    assert_eq!(x(&desk), 0.0, "there is nothing before the beginning");
}

#[test]
fn what_has_just_begun_is_seen_at_the_edge() {
    let spans = vec![Span::new("a", 0, "Pytanie", 86_399_000.0, 86_400_000.0, Tone::Data(1)).goes_on()];
    let mut desk = Desk::new(Spans::new(&[], spans, Locale::new("pl")).clock(0, 86_400_000.0));
    desk.send(SpansMsg::Size(400.0));
    let one = desk.live.find(&Key::from("a")).expect("the span");
    assert!(desk.paper.place(one, "x") + desk.paper.place(one, "w") <= 400.0);
}

fn stack(names: &[&str], time: f64) -> (Vec<Frame>, f64) {
    (names.iter().map(|name| Frame { name: (*name).into(), from: "libc.so.6".into(), kind: 0 }).collect(), time)
}

fn flame() -> Desk<Flame> {
    let stacks = [stack(&["main", "read"], 10.0), stack(&["main", "write", "flush"], 30.0), stack(&["main"], 20.0), stack(&["idle"], 40.0)];
    let mut desk = Desk::new(Flame::new("Pomiar", &["Program"], number("próbka|próbki|próbek", 0), Locale::new("pl")).stacks(stacks));
    desk.send(FlameMsg::Size(1000.0));
    desk
}

/// Every box: what it says, its row, where it begins and how wide it is.
fn boxes(desk: &Desk<Flame>) -> Vec<(String, f64, f64, f64)> {
    let place = |id: u32, slot: &str| desk.paper.place(id, slot);
    desk.paper.having("tv-flame__box").into_iter().map(|id| (desk.paper.attr(id, "aria-label").to_owned(), place(id, "y") / 22.0, place(id, "x").round(), (place(id, "w") + 1.0).round())).collect()
}

#[test]
fn a_box_is_as_wide_as_its_share_and_lies_under_the_one_that_called_it() {
    let desk = flame();
    let seen = boxes(&desk);
    let expected = [("Pomiar, 100%", 0.0, 0.0, 1000.0), ("main, 60%", 1.0, 0.0, 600.0), ("write, 30%", 2.0, 0.0, 300.0), ("flush, 30%", 3.0, 0.0, 300.0), ("read, 10%", 2.0, 300.0, 100.0), ("idle, 40%", 1.0, 600.0, 400.0)];
    assert_eq!(seen, expected.map(|(name, row, x, wide)| (name.to_owned(), row, x, wide)));
}

#[test]
fn a_pressed_box_becomes_the_whole_and_pressing_it_again_goes_back_to_its_caller() {
    let mut desk = flame();
    let write = desk.paper.having("tv-flame__box")[2];
    desk.press(write);
    let seen = boxes(&desk);
    assert_eq!(seen.iter().map(|(name, _, x, wide)| (name.as_str(), *x, *wide)).collect::<Vec<_>>(), [("Pomiar, 100%", 0.0, 1000.0), ("main, 60%", 0.0, 1000.0), ("write, 30%", 0.0, 1000.0), ("flush, 30%", 0.0, 1000.0)]);
    desk.press(write);
    assert_eq!(boxes(&desk)[2], ("write, 30%".to_owned(), 2.0, 0.0, 500.0));
}

#[test]
fn a_found_function_is_counted_once_even_when_it_calls_itself() {
    let stacks = [stack(&["walk", "walk"], 30.0), stack(&["idle"], 70.0)];
    let mut desk = Desk::new(Flame::new("Pomiar", &["Program"], number("", 0), Locale::new("pl")).stacks(stacks));
    desk.send(FlameMsg::Size(1000.0));
    desk.send(FlameMsg::Find("WALK".into()));
    assert_eq!(desk.words("tv-flame__found"), ["razem 30%"]);
    assert_eq!(desk.paper.having("is-hushed").len(), 2);
}

#[test]
fn two_measurements_are_compared_by_share_not_by_length() {
    // Twice as long, and only one of the two takes a bigger part than before.
    let now = [stack(&["parse"], 120.0), stack(&["send"], 80.0)];
    let then = [stack(&["parse"], 40.0), stack(&["send"], 60.0)];
    let mut desk = Desk::new(Flame::new("Pomiar", &[], number("", 0), Locale::new("pl")).stacks(now).before(then));
    desk.send(FlameMsg::Size(1000.0));
    let tones: Vec<_> = desk.paper.having("tv-flame__box").into_iter().map(|id| desk.paper.attr(id, "data-tone").to_owned()).collect();
    assert_eq!(tones, ["plain", "bad", "good"]);
    desk.send(FlameMsg::Over(Some(1)));
    assert!(desk.words("tv-read__value").iter().any(|says| says == "+20,0 p.p."), "{:?}", desk.words("tv-read__value"));
}
