//! An explanation of *recorded* change, never a guess based on unrelated leaderboards.
//! Logs are hourly buckets. Compare equal numbers of completed buckets at the last
//! scan, leaving the live hour in ordinary totals but never in the comparison.
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Window {
    start: i64,
    finish: i64, // exclusive
    shift: i64,
    tz_seconds: i64,
}
impl Window {
    pub(super) fn new(
        first_local_day: i64,
        span_days: i64,
        tz_seconds: i64,
        observed_through: i64,
    ) -> Self {
        // Hour indices are on the report's local clock. Convert back to actual
        // UTC instants only at the API boundary, including half/quarter-hour offsets.
        let start = first_local_day * 24;
        let shift = span_days * 24;
        Self {
            start,
            tz_seconds,
            finish: (start + shift)
                .min((observed_through + tz_seconds).div_euclid(3600))
                .max(start),
            shift,
        }
    }

    pub(super) fn paired(self, hours: impl Iterator<Item = (i64, i64)>) -> Vec<u8> {
        let mut p = vec![0; (self.finish - self.start) as usize];
        for (first, last) in hours {
            if first != last {
                // Unknown legacy time: invalidate *both* possible local hours
                // (and their paired offsets), even if precise rows are also present.
                for h in [first, last] {
                    if self.side(h).is_some() { p[self.index(h)] |= 4; }
                }
            } else if let Some(side) = self.side(first) {
                p[self.index(first)] |= 1 << side;
            }
        }
        p
    }

    fn index(self, h: i64) -> usize {
        (if h < self.start { h + self.shift } else { h } - self.start) as usize
    }

    pub(super) fn matches(self, h: i64, paired: &[u8]) -> bool {
        paired.get(self.index(h)) == Some(&3)
    }

    pub(super) fn side(self, h: i64) -> Option<usize> {
        if (self.start..self.finish).contains(&h) {
            Some(1)
        } else if (self.start - self.shift..self.finish - self.shift).contains(&h) {
            Some(0)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Counts {
    tokens: u64,
    requests: u64,
    priced: u64,
    cost: f64,
    cost_correction: f64,
}
impl Counts {
    fn add(&mut self, tokens: u64, requests: u64, cost: Option<f64>) {
        self.tokens += tokens;
        self.requests += requests;
        if let Some(value) = cost {
            self.priced += requests;
            // Neumaier summation: small estimates must not disappear when added
            // to larger ones. Each aggregate may see the same rows in another order.
            let next = self.cost + value;
            if self.cost.abs() >= value.abs() {
                self.cost_correction += (self.cost - next) + value;
            } else {
                self.cost_correction += (value - next) + self.cost;
            }
            self.cost = next;
        }
    }
    fn estimate(self) -> f64 {
        self.cost + self.cost_correction
    }
}

// Compare measured aggregates, not rounded display values. Use a scale-relative
// guard solely for arithmetic noise from f64 prices, never a currency cutoff.
fn difference([before, after]: [Counts; 2], cost: bool) -> f64 {
    if !cost {
        return (i128::from(after.tokens) - i128::from(before.tokens)) as f64;
    }
    let (a, b) = (before.estimate(), after.estimate());
    let d = b - a;
    if d.abs() <= a.abs().max(b.abs()) * (f64::EPSILON * 2.0) {
        0.0
    } else {
        d
    }
}

#[derive(Default)]
struct Session {
    pair: [Counts; 2],
    title: Option<String>,
    dir: Option<String>,
}
#[derive(Default)]
struct Group {
    pair: [Counts; 2],
    accounts: BTreeMap<String, [Counts; 2]>,
    sessions: BTreeMap<String, Session>,
}

#[derive(Default)]
pub(super) struct Changes {
    total: [Counts; 2],
    groups: BTreeMap<(String, String), Group>,
}

// Do not clone an identifier on every hourly record once its entry exists.
fn slot<'a, V: Default>(map: &'a mut BTreeMap<String, V>, name: &str) -> &'a mut V {
    if map.contains_key(name) {
        map.get_mut(name).unwrap()
    } else {
        map.entry(name.to_owned()).or_default()
    }
}

impl Changes {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn add(
        &mut self,
        side: usize,
        agent: &str,
        model: &str,
        account: &str,
        session: &str,
        title: Option<&str>,
        dir: Option<&str>,
        tokens: u64,
        requests: u64,
        cost: Option<f64>,
    ) {
        if requests == 0 {
            return;
        }
        let g = self
            .groups
            .entry((agent.to_owned(), model.to_owned()))
            .or_default();
        self.total[side].add(tokens, requests, cost);
        g.pair[side].add(tokens, requests, cost);
        slot(&mut g.accounts, account)[side].add(tokens, requests, cost);
        let s = slot(&mut g.sessions, session);
        s.pair[side].add(tokens, requests, cost);
        if s.title.is_none() {
            s.title = title.filter(|s| !s.is_empty()).map(str::to_owned);
        }
        if s.dir.is_none() {
            s.dir = dir.filter(|s| !s.is_empty()).map(str::to_owned);
        }
    }

    pub(super) fn view(
        &self,
        w: Window,
        paired: &[u8],
        account_label: impl Fn(&str, &str) -> (String, String, String),
        title_for: impl Fn(&str, &str) -> Option<String>,
    ) -> Value {
        let pair = |v: [Counts; 2], cost| {
            let delta = difference(v, cost);
            if cost {
                json!({"previous": v[0].estimate(), "current": v[1].estimate(), "delta": delta})
            } else {
                json!({"previous": v[0].tokens, "current": v[1].tokens, "delta": delta})
            }
        };
        let metric = |cost: bool| -> Value {
            if w.finish == w.start {
                return json!({"status":"no_completed_hour"});
            }
            if !paired.contains(&3) || self.total[0].requests == 0 {
                return json!({"status":"no_baseline"});
            }
            if cost && self.total.iter().any(|v| v.priced != v.requests) {
                return json!({"status":"partial_pricing"});
            }
            let mut out = pair(self.total, cost);
            out["status"] = json!("ready");
            let change = |v: &[Counts; 2]| difference(*v, cost);
            let net = change(&self.total);
            if net == 0. {
                return out;
            }
            let scored = |v: &[Counts; 2]| change(v) * net.signum();
            // Stable iteration plus strict improvement makes ties deterministic.
            let mut best = 0.;
            let mut lead = None;
            for ((agent, model), g) in &self.groups {
                let score = scored(&g.pair);
                if score > best {
                    best = score;
                    lead = Some((agent, model, g));
                }
            }
            let Some((agent, model, g)) = lead else {
                return out;
            };
            let mut driver = pair(g.pair, cost);
            driver["agent"] = json!(agent);
            driver["model"] = json!(model);
            // Keep the wire size constant. All details are inside this model,
            // including old-only accounts/sessions when explaining a decrease.
            let mut accounts: Vec<_> = g.accounts.iter().filter(|(_, p)| scored(p) > 0.).collect();
            accounts.sort_by(|(ka, a), (kb, b)| {
                scored(b).total_cmp(&scored(a)).then_with(|| ka.cmp(kb))
            });
            driver["account_count"] = json!(accounts.len());
            driver["accounts"] = json!(accounts
                .into_iter()
                .take(3)
                .map(|(key, p)| {
                    let (name, kind, provider) = account_label(agent, key);
                    let mut v = pair(*p, cost);
                    v["name"] = json!(name);
                    v["kind"] = json!(kind);
                    v["provider"] = json!(provider);
                    v
                })
                .collect::<Vec<_>>());
            let mut sessions: Vec<_> = g
                .sessions
                .iter()
                .filter(|(_, s)| scored(&s.pair) > 0.)
                .collect();
            sessions.sort_by(|(ka, a), (kb, b)| {
                scored(&b.pair)
                    .total_cmp(&scored(&a.pair))
                    .then_with(|| ka.cmp(kb))
            });
            driver["session_count"] = json!(sessions.len());
            driver["sessions"] = json!(sessions
                .into_iter()
                .take(3)
                .map(|(id, s)| {
                    let mut v = pair(s.pair, cost);
                    v["title"] = json!(s.title.clone().or_else(|| title_for(agent, id)));
                    v["dir"] = json!(s.dir);
                    // Never send raw fallback paths/keys just to identify an untitled row.
                    v["id_hint"] = json!((crate::history::valid_id(id))
                        .then(|| id.chars().take(8).collect::<String>()));
                    v
                })
                .collect::<Vec<_>>());
            out["driver"] = driver;
            out
        };
        json!({ "unit": "completed_hours", "from": w.start * 3600 - w.tz_seconds, "until": w.finish * 3600 - w.tz_seconds,
            "previous_from": (w.start - w.shift) * 3600 - w.tz_seconds, "previous_until": (w.finish - w.shift) * 3600 - w.tz_seconds,
            "hours": w.finish - w.start, "paired_hours": paired.iter().filter(|x| **x==3).count(),
            "coverage": self.total.map(|v| json!({"requests":v.requests,"priced":v.priced})), "tokens": metric(false), "cost": metric(true) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn labels(a: &str, _: &str) -> (String, String, String) {
        (a.to_string(), "official".into(), String::new())
    }
    fn view(data: &Changes) -> Value {
        data.view(
            Window::new(5, 1, 0, 5 * 86400 + 7 * 3600 + 59),
            &[3; 7],
            labels,
            |_, _| None,
        )
    }
    #[test]
    fn cutoffs_are_equal_exclusive_and_match_fractional_zones() {
        let w = Window::new(5, 1, 5 * 3600 + 1800, 5 * 86400 + 5 * 3600 + 59);
        assert_eq!(w.start, 120);
        assert_eq!(w.finish, 130);
        assert_eq!(
            (w.side(119), w.side(120), w.side(129), w.side(130)),
            (None, Some(1), Some(1), None)
        );
        assert_eq!(
            (w.side(95), w.side(96), w.side(105), w.side(106)),
            (None, Some(0), Some(0), None)
        );
        let none = Window::new(5, 1, 0, 3 * 86400);
        assert_eq!(none.start, none.finish);
    }
    #[test]
    fn driver_is_biggest_change_not_current_leader_and_details_are_intersections() {
        let mut data = Changes::default();
        for (side, m, a, s, t) in [
            (0, "steady", "outside", "one", 1000),
            (1, "steady", "outside", "one", 1000),
            (0, "rising", "target", "two", 5),
            (1, "rising", "target", "two", 65),
            (1, "rising", "other", "two", 5),
            (0, "rising", "other", "three", 9),
        ] {
            data.add(side, "A", m, a, s, Some(s), None, t, 1, Some(t as f64));
        }
        let v = view(&data);
        let d = &v["tokens"]["driver"];
        assert_eq!(d["model"], "rising");
        assert_eq!(d["previous"], 14);
        assert_eq!(d["current"], 70);
        assert_eq!(d["accounts"].as_array().unwrap().len(), 1);
        assert_eq!(d["sessions"][0]["title"], "two");
        assert_eq!(d["sessions"][0]["current"], 70);
        assert_eq!(v["cost"]["driver"]["model"], "rising");
    }
    #[test]
    fn sub_cent_costs_have_consistent_totals_and_driver_rows() {
        let mut d = Changes::default();
        for key in ["a", "b"] {
            d.add(0, "codex", key, key, key, None, None, 1, 1, Some(0.0));
            d.add(1, "codex", key, key, key, None, None, 1, 1, Some(0.000_031));
        }
        let v = view(&d);
        let difference = &v["cost"];
        assert_eq!(difference["delta"].as_f64(), Some(0.000_062));
        assert_eq!(difference["driver"]["model"], "a");
        assert_eq!(difference["driver"]["delta"].as_f64(), Some(0.000_031));
        assert_eq!(
            difference["driver"]["accounts"][0]["delta"].as_f64(),
            Some(0.000_031)
        );
        assert_eq!(
            difference["driver"]["sessions"][0]["delta"].as_f64(),
            Some(0.000_031)
        );
    }

    #[test]
    fn opposite_micro_costs_cancel_and_arithmetic_noise_is_not_a_change() {
        let mut d = Changes::default();
        for (side, key, cost) in [(0, "a", 0.1 + 0.2), (1, "b", 0.3)] {
            d.add(side, "codex", key, key, key, None, None, 1, 1, Some(cost));
        }
        assert_eq!(view(&d)["cost"]["delta"].as_f64(), Some(0.0));
        assert!(view(&d)["cost"]["driver"].is_null());
        let mut d = Changes::default();
        for (side, key, cost) in [
            (0, "a", 0.000_031),
            (1, "a", 0.000_062),
            (0, "b", 0.000_062),
            (1, "b", 0.000_031),
        ] {
            d.add(side, "codex", key, key, key, None, None, 1, 1, Some(cost));
        }
        assert_eq!(view(&d)["cost"]["delta"].as_f64(), Some(0.0));
        assert!(view(&d)["cost"]["driver"].is_null());
    }

    #[test]
    fn true_zero_is_comparable_and_same_named_accounts_stay_separate() {
        let mut d = Changes::default();
        for (side, key, t) in [
            (0, "api-a", 2),
            (1, "api-a", 5),
            (0, "api-b", 3),
            (1, "api-b", 12),
        ] {
            d.add(
                side,
                "codex",
                "rising",
                key,
                key,
                None,
                None,
                t,
                1,
                Some(0.),
            );
        }
        let result = d.view(
            Window::new(5, 1, 0, 5 * 86400 + 3600),
            &[3],
            |_, key| ("work".into(), "api".into(), key.to_owned()),
            |_, _| None,
        );
        assert_eq!(result["cost"]["status"], "ready");
        assert_eq!(result["cost"]["previous"], 0.);
        assert!(result["cost"]["driver"].is_null());
        let rows = &result["tokens"]["driver"]["accounts"];
        assert_eq!(rows[0]["name"], rows[1]["name"]);
        assert_eq!(rows[0]["provider"], "api-b");
        assert_eq!(rows[1]["provider"], "api-a");
    }
    #[test]
    fn declines_include_previous_only_and_coverage_prevents_false_price_explanations() {
        let w = Window::new(5, 1, 0, 5 * 86400 + 7 * 3600 + 59);
        let presence = w.paired([120, 122, 96, 97, 120, 140].into_iter().map(|h| (h,h)));
        assert_eq!(presence, [3, 1, 2, 0, 0, 0, 0]);
        assert!(w.matches(96, &presence));
        assert!(!w.matches(122, &presence));
        let mut data = Changes::default();
        assert_eq!(view(&data)["tokens"]["status"], "no_baseline");
        data.add(
            0,
            "A",
            "old",
            "hidden",
            "path/secret",
            None,
            None,
            20,
            1,
            None,
        );
        let v = view(&data);
        assert_eq!(v["cost"]["status"], "partial_pricing");
        assert_eq!(v["tokens"]["driver"]["current"], 0);
        assert!(v["tokens"]["driver"]["sessions"][0]["id_hint"].is_null());
        assert!(!v.to_string().contains("path/secret"));
        assert!(!v.to_string().contains("hidden"));
    }
}
