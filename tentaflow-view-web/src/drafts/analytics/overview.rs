// =============================================================================
// File: tentaflow-view-web/src/drafts/analytics/overview.rs
// Purpose: Whether it is well: six numbers, how they came in time, and who and
//          what took the most.
// =============================================================================

use tentaflow_view::cards::{figures, Figure, Way};
use tentaflow_view::chart::shares::{Shares, SharesMsg};
use tentaflow_view::chart::{Chart, ChartMsg, Plot, Shape};
use tentaflow_view::data::Tone;
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Str};

use super::numbers::{chance, number, Period, Span, ACCOUNTS, MODELS, PEOPLE, READ, SERVERS};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Measure {
    Tokens,
    Asks,
    Errors,
    Cost,
}

#[derive(Clone, Debug)]
pub enum OverviewMsg {
    Measure(Measure),
    Chart(ChartMsg),
    Shares(usize, SharesMsg),
    Go(&'static str),
}

const LISTS: [(&str, &str); 3] = [("models", "Modele"), ("people", "Kto używa"), ("servers", "Serwery")];

pub struct Overview {
    locale: Locale,
    span: Span,
    measure: Measure,
    chart: Nested<Chart>,
    shares: Vec<Nested<Shares>>,
}

impl Overview {
    pub fn new(span: Span, locale: Locale) -> Overview {
        let tokens = number("tokens", "Tokeny", 0, "");
        let part = |name: &str, share: f64| (Str::from(name), Str::from(name), (span.tokens() * share).round());
        let lists = [
            MODELS.iter().map(|one| part(one.name, one.share)).collect::<Vec<_>>(),
            {
                let mut all: Vec<_> = PEOPLE.iter().chain(&ACCOUNTS).map(|(name, _, share, _)| part(name, *share)).collect();
                all.sort_by(|a, b| b.2.total_cmp(&a.2));
                all
            },
            SERVERS.iter().map(|one| part(one.name, one.share)).collect(),
        ];
        let shares = lists.into_iter().zip(LISTS).map(|(parts, (id, _))| Nested::new(id, Shares::new(tokens.clone(), parts, locale.clone()).opens())).collect();
        let mut overview = Overview { chart: Nested::new("time", Chart::new(Plot::new(Shape::Bars, span.axis(), tokens), locale.clone())), measure: Measure::Tokens, shares, span, locale };
        overview.draws();
        overview
    }

    fn plot(&self) -> Plot {
        let (at, weights) = self.span.parts(&self.locale);
        let of = |whole: f64, decimals: i32, salt: usize| {
            let scale = 10f64.powi(decimals);
            weights.iter().enumerate().map(|(at, weight)| Some((whole * weight * (0.94 + 0.12 * chance(at, salt)) * scale).round() / scale)).collect::<Vec<_>>()
        };
        let plot = |field| Plot::new(Shape::Bars, self.span.axis(), field).at(at.clone()).high(210.0);
        match self.measure {
            Measure::Tokens => plot(number("tokens", "Tokeny", 0, "")).stacked().series("read", "Przeczytane", of(self.span.tokens() * READ, 0, 1)).series("wrote", "Napisane", of(self.span.tokens() * (1.0 - READ), 0, 2)),
            Measure::Asks => plot(number("asks", "Zapytania", 0, "")).series("asks", "Zapytania", of(self.span.asks(), 0, 3)),
            Measure::Errors => plot(number("errors", "Błędy", 0, "")).stacked().series("limit", "Wyczerpany limit", of(self.span.asks() * 0.0012, 0, 4)).series("bad", "Model nie odpowiedział", of(self.span.asks() * 0.0021, 0, 5)),
            Measure::Cost => plot(number("cost", "Koszt", 2, "zł")).series("cost", "Koszt", of(self.span.cost(), 2, 6)),
        }
    }

    fn draws(&mut self) {
        self.chart = Nested::new("time", Chart::new(self.plot(), self.locale.clone()));
    }

    fn numbers(&self) -> Node<OverviewMsg> {
        let l = &self.locale;
        let (_, weights) = self.span.parts(l);
        let line = |salt: usize, noise: f64, trend: f64| weights.iter().enumerate().map(|(at, _)| Some(1.0 + trend * at as f64 + noise * chance(at, salt))).collect::<Vec<_>>();
        let use_line = || weights.iter().map(|weight| Some(*weight)).collect::<Vec<_>>();
        let than = match self.span.period { Period::Month => "niż w zeszłym miesiącu", Period::Day => "niż dzień wcześniej", Period::Hour => "niż godzinę wcześniej" };
        figures([
            Figure::new("Tokeny", &l.about(self.span.tokens())).icon("hash").went(Way::Up, Tone::Plain, format!("12% więcej {than}")).line(use_line()).node(),
            Figure::new("Zapytania", &l.number(self.span.asks(), 0)).icon("message").went(Way::Up, Tone::Plain, format!("8% więcej {than}")).line(use_line()).node(),
            Figure::new("Pierwsze słowo", "340 ms").icon("clock").went(Way::Down, Tone::Good, format!("40 ms szybciej {than}")).line(line(21, 0.5, -0.012)).sends(OverviewMsg::Go("models")),
            Figure::new("Pisanie", "58 tokenów/s").icon("zap").says("tyle samo co wcześniej").line(line(22, 0.4, 0.0)).sends(OverviewMsg::Go("models")),
            Figure::new("Błędy", "0,33%").icon("alert").went(Way::Up, Tone::Warn, "najwięcej: Gemma 4 27B").line(line(23, 0.8, 0.03)).sends(OverviewMsg::Go("models")),
            Figure::new("Koszt", &format!("{} zł", l.number(self.span.cost(), if self.span.cost() < 100.0 { 2 } else { 0 }))).icon("wallet").says("bez Gemma 4 27B, nie ma ceny").line(use_line()).sends(OverviewMsg::Go("models")),
        ])
    }
}

impl Control for Overview {
    type Msg = OverviewMsg;

    fn view(&self) -> Node<OverviewMsg> {
        let turns = [("Tokeny", Measure::Tokens), ("Zapytania", Measure::Asks), ("Błędy", Measure::Errors), ("Koszt", Measure::Cost)];
        let switch = parts::switcher("Co pokazać na wykresie".into(), turns.map(|(says, measure)| (None, says.into(), measure == self.measure, OverviewMsg::Measure(measure))));
        parts::stack([
            self.numbers(),
            parts::card("W czasie".into(), Some(switch)).child(self.chart.view(OverviewMsg::Chart)),
            parts::beside(320, LISTS.iter().enumerate().map(|(at, (id, title))| {
                let all = Button::new("Wszystko").after("chevron-right").small().weight(Weight::Quiet).sends(OverviewMsg::Go(id));
                parts::card((*title).into(), Some(all)).child(self.shares[at].view(move |message| OverviewMsg::Shares(at, message)))
            })),
        ])
    }

    fn update(&mut self, message: OverviewMsg, cx: &mut Cx<OverviewMsg>) {
        match message {
            OverviewMsg::Measure(measure) => {
                self.measure = measure;
                self.draws();
            }
            OverviewMsg::Chart(message) => drop(self.chart.update(message, cx, OverviewMsg::Chart)),
            OverviewMsg::Shares(at, message) => {
                if !self.shares[at].update(message, cx, move |message| OverviewMsg::Shares(at, message)).is_empty() {
                    cx.emit("tab", vec![("id".into(), tentaflow_view::data::Value::Text(LISTS[at].0.into()))]);
                }
            }
            OverviewMsg::Go(tab) => cx.emit("tab", vec![("id".into(), tentaflow_view::data::Value::Text(tab.into()))]),
        }
    }
}
