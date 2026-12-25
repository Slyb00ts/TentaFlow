// =============================================================================
// File: tentaflow-view-web/src/drafts/analytics/mod.rs
// Purpose: How much the program is used, by whom and for how much, what the
//          limits are, and measurements of a server. The numbers are made up,
//          but every table adds up to the same whole.
// =============================================================================

mod limits;
mod numbers;
mod overview;
mod report;
mod runs;
mod start;
mod usage;

use tentaflow_view::data::{Choice, Field, FieldKind, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::frame::Family;
use tentaflow_view::head::{page, tabs, Head, Tab};
use tentaflow_view::node::{boxed, On};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::toasts::{Toasts, ToastsMsg};
use tentaflow_view::windows::{menu, Size, Window};
use tentaflow_view::{Control, Cx, Effect, Locale, Nested, Node, Say, Str, Told};

use super::picked;
use limits::{Limits, LimitsMsg};
use numbers::{Period, Span, EVERY, MODELS, SERVERS};
use overview::{Overview, OverviewMsg};
use report::{Report, ReportMsg};
use runs::{Runs, RunsMsg};
use usage::{Usage, UsageMsg, What};

const TABS: [(&str, &str); 6] = [("overview", "Przegląd"), ("people", "Kto używa"), ("models", "Modele"), ("servers", "Serwery"), ("limits", "Limity"), ("runs", "Pomiary")];

#[derive(Clone, Debug)]
pub enum AnalyticsMsg {
    Go(Str),
    /// Which hour, day or month; `0` is the present one.
    Move(i64),
    Length(Period),
    Periods,
    Narrow,
    Narrowed(FormMsg),
    Apply,
    Close,
    Csv,
    Overview(OverviewMsg),
    Usage(UsageMsg),
    Limits(LimitsMsg),
    Runs(RunsMsg),
    Report(ReportMsg),
    Toasts(ToastsMsg),
}

#[derive(Clone, Copy, PartialEq)]
enum Open {
    Nothing,
    Periods,
    Narrow,
}

pub struct Analytics {
    locale: Locale,
    now: i64,
    tab: Str,
    period: Period,
    back: i64,
    server: Str,
    model: Str,
    open: Open,
    narrow: Form,
    overview: Nested<Overview>,
    usage: Nested<Usage>,
    limits: Nested<Limits>,
    runs: Nested<Runs>,
    report: Option<Nested<Report>>,
    toasts: Toasts<AnalyticsMsg>,
}

impl Analytics {
    /// `state` names the tab and what is open in it: `runs,new`, `runs,report`.
    pub fn new(locale: Locale, now: i64, state: &str) -> Analytics {
        let has = |word: &str| state.split(',').any(|own| own == word);
        let tab = TABS.iter().map(|(id, _)| *id).find(|id| has(id)).unwrap_or("overview");
        let span = Span { period: Period::Month, back: 0, now, share: 1.0 };
        let mut analytics = Analytics {
            tab: tab.into(),
            period: Period::Month,
            back: 0,
            server: EVERY.into(),
            model: EVERY.into(),
            open: Open::Nothing,
            narrow: Form::new("narrow", Vec::new().into(), locale.clone()),
            overview: Nested::new("overview", Overview::new(span, locale.clone())),
            usage: Nested::new("usage", Usage::new(What::of(tab), span, state, locale.clone())),
            limits: Nested::new("limits", Limits::new(state, locale.clone())),
            runs: Nested::new("runs", Runs::new(state, now, locale.clone())),
            report: None,
            toasts: Toasts::new(locale.clone()),
            locale,
            now,
        };
        if has("report") || has("compare") {
            analytics.report = Some(Nested::new("report", Report::new(has("compare"), state, now, analytics.locale.clone())));
        }
        analytics
    }

    fn span(&self) -> Span {
        let part = |all: &[(&str, f64)], chosen: &str| all.iter().find(|(name, _)| *name == chosen).map_or(1.0, |(_, share)| *share);
        Span { period: self.period, back: self.back, now: self.now, share: part(&SERVERS.map(|one| (one.name, one.share)), &self.server) * part(&MODELS.map(|one| (one.name, one.share)), &self.model) }
    }

    /// The numbers of another time or of a part of the program.
    fn again(&mut self) {
        let span = self.span();
        self.overview = Nested::new("overview", Overview::new(span, self.locale.clone()));
        self.usage = Nested::new("usage", Usage::new(What::of(&self.tab), span, "", self.locale.clone()));
    }

    fn goes(&mut self, tab: &str) {
        self.tab = tab.into();
        self.report = None;
        if What::is(tab) {
            self.again();
        }
    }

    /// One line that says what the numbers are about, and changes it.
    fn about(&self) -> Vec<Node<AnalyticsMsg>> {
        let step = |glyph, says: &str, by: i64, off| Button::new(says).icon(glyph).bare().weight(Weight::Quiet).off(off).sends(AnalyticsMsg::Move(by));
        let chosen: Vec<&str> = [&*self.server, &*self.model].into_iter().filter(|one| *one != EVERY).collect();
        let says = if chosen.is_empty() { "Wszystkie serwery i modele".to_owned() } else { chosen.join(", ") };
        vec![
            parts::line([
                step("chevron-left", "Wcześniej", 1, false),
                Button::new(self.span().says(&self.locale)).after("chevron-down").sends(AnalyticsMsg::Periods).key("periods").attr("aria-haspopup", "menu"),
                step("chevron-right", "Później", -1, self.back == 0),
            ]),
            Button::new(says).icon("filter").brief().on(!chosen.is_empty()).sends(AnalyticsMsg::Narrow),
            Button::new("Pobierz CSV").icon("download").bare().sends(AnalyticsMsg::Csv),
        ]
    }

    fn window(&self) -> Option<Node<AnalyticsMsg>> {
        Some(match self.open {
            Open::Nothing => return None,
            Open::Periods => menu("periods", "Okres", AnalyticsMsg::Close).all([(Period::Hour, "Godzina"), (Period::Day, "Dzień"), (Period::Month, "Miesiąc")].map(|(period, says)| {
                parts::item(Some(if period == self.period { "check" } else { "calendar" }), says, if period == self.period { "is-on" } else { "" }).sends(On::Press, AnalyticsMsg::Length(period))
            })),
            Open::Narrow => Window::new("narrow", "Co pokazać")
                .icon("filter")
                .size(Size::Small)
                .child(self.narrow.view(None).map(AnalyticsMsg::Narrowed))
                .foot([Button::new("Anuluj").weight(Weight::Quiet).sends(AnalyticsMsg::Close), Button::new("Pokaż").weight(Weight::Main).sends(AnalyticsMsg::Apply)])
                .enter(AnalyticsMsg::Apply)
                .node(&self.locale, AnalyticsMsg::Close),
        })
    }

    fn follow(&mut self, told: Vec<Told>, cx: &mut Cx<AnalyticsMsg>) {
        for (name, data) in told {
            let id: Str = data.first().and_then(|(_, value)| value.text()).unwrap_or("").into();
            match name {
                "tab" => self.goes(&id),
                "report" => self.report = Some(Nested::new("report", Report::new(false, "", self.now, self.locale.clone()))),
                "compare" => self.report = Some(Nested::new("report", Report::new(true, "", self.now, self.locale.clone()))),
                "back" => self.report = None,
                "again" => {
                    self.report = None;
                    self.runs.update(RunsMsg::New, cx, AnalyticsMsg::Runs);
                }
                "measure" => {
                    self.goes("runs");
                    self.runs.update(RunsMsg::New, cx, AnalyticsMsg::Runs);
                }
                _ => {}
            }
        }
    }
}

impl Control for Analytics {
    type Msg = AnalyticsMsg;

    fn view(&self) -> Node<AnalyticsMsg> {
        if let Some(report) = &self.report {
            return boxed("").child(report.view(AnalyticsMsg::Report).key("report")).child(self.toasts.view(AnalyticsMsg::Toasts));
        }
        let all = TABS.map(|(id, label)| Tab::new(id, label));
        let head = Head::new("Analityka").icon("trend", Family::Data).tabs(tabs("Analityka", &all, &self.tab, AnalyticsMsg::Go)).wide();
        let (does, body) = match &*self.tab {
            "overview" => (self.about(), self.overview.view(AnalyticsMsg::Overview)),
            "limits" => (vec![Button::new("Nowy limit").icon("plus").weight(Weight::Main).sends(AnalyticsMsg::Limits(LimitsMsg::New))], self.limits.view(AnalyticsMsg::Limits)),
            "runs" => (vec![Button::new("Ustawienia pomiarów").icon("settings").bare().sends(AnalyticsMsg::Runs(RunsMsg::Settings)), Button::new("Nowy pomiar").icon("plus").weight(Weight::Main).off(self.runs.is_running()).sends(AnalyticsMsg::Runs(RunsMsg::New))], self.runs.view(AnalyticsMsg::Runs)),
            _ => (self.about(), self.usage.view(AnalyticsMsg::Usage)),
        };
        boxed("").child(page(head.does(does), [body.key(self.tab.clone())])).maybe(self.window()).child(self.toasts.view(AnalyticsMsg::Toasts))
    }

    fn update(&mut self, message: AnalyticsMsg, cx: &mut Cx<AnalyticsMsg>) {
        let told = match message {
            AnalyticsMsg::Go(tab) => return self.goes(&tab),
            AnalyticsMsg::Move(by) => {
                self.back = (self.back + by).max(0);
                return self.again();
            }
            AnalyticsMsg::Periods => return self.open = Open::Periods,
            AnalyticsMsg::Length(period) => {
                (self.period, self.back, self.open) = (period, 0, Open::Nothing);
                return self.again();
            }
            AnalyticsMsg::Narrow => {
                let one = |id: &str, label: &str, names: Vec<&str>| {
                    let all = std::iter::once(EVERY).chain(names).map(|name| Choice::new(name, name, Tone::Plain));
                    Field::new(id, label, FieldKind::Choice(all.collect::<Vec<_>>().into())).required()
                };
                let fields = vec![one("server", "Serwer", SERVERS.map(|one| one.name).to_vec()), one("model", "Model", MODELS.map(|one| one.name).to_vec())];
                self.narrow = Form::new("narrow", fields.into(), self.locale.clone()).with("server", Value::Text(self.server.clone())).with("model", Value::Text(self.model.clone()));
                return self.open = Open::Narrow;
            }
            AnalyticsMsg::Narrowed(message) => return cx.inside(AnalyticsMsg::Narrowed, |cx| self.narrow.update(message, cx)),
            AnalyticsMsg::Apply => {
                self.server = picked(&self.narrow, "server").unwrap_or(EVERY.into());
                self.model = picked(&self.narrow, "model").unwrap_or(EVERY.into());
                self.open = Open::Nothing;
                return self.again();
            }
            AnalyticsMsg::Close => return self.open = Open::Nothing,
            AnalyticsMsg::Csv => {
                let rows = MODELS.map(|one| format!("{};{:.0}\n", one.name, self.span().tokens() * one.share)).concat();
                cx.effects.push(Effect::Save { name: "analityka.csv".into(), text: format!("model;tokeny\n{rows}") });
                cx.say(Say::good("Pobrano analityka.csv"));
                Vec::new()
            }
            AnalyticsMsg::Overview(message) => self.overview.update(message, cx, AnalyticsMsg::Overview),
            AnalyticsMsg::Usage(message) => self.usage.update(message, cx, AnalyticsMsg::Usage),
            AnalyticsMsg::Limits(message) => self.limits.update(message, cx, AnalyticsMsg::Limits),
            AnalyticsMsg::Runs(message) => self.runs.update(message, cx, AnalyticsMsg::Runs),
            AnalyticsMsg::Report(message) => match &mut self.report {
                Some(report) => report.update(message, cx, AnalyticsMsg::Report),
                None => return,
            },
            AnalyticsMsg::Toasts(message) => {
                if let Some(message) = self.toasts.update(message, cx, AnalyticsMsg::Toasts) {
                    self.update(message, cx);
                }
                return;
            }
        };
        self.follow(told, cx);
        self.toasts.gather(cx, AnalyticsMsg::Toasts);
    }
}
