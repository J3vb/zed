use std::{cell::Cell, rc::Rc};

use agent_client_protocol::{Agent, v1, v2};
use chrono::DateTime;

pub const UNAVAILABLE: &str = "Not available yet";

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Limit {
    pub percent_left: Option<f64>,
    pub resets_at: Option<i64>,
}

impl Limit {
    fn current(self, now: i64) -> Self {
        if self.resets_at.is_some_and(|reset| reset <= now) {
            Self::default()
        } else {
            self
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub five_hours: Limit,
    pub weekly: Limit,
}

#[derive(Clone, Copy)]
enum Plan {
    Claude,
    ChatGpt,
}

#[derive(Clone, Copy, Default)]
struct State {
    plan: Option<Plan>,
    snapshot: Snapshot,
    generation: u64,
    closed: bool,
}

#[derive(Default, Clone)]
pub struct Quota(Rc<Cell<State>>);

impl Quota {
    pub fn initialize(&self, agent: &str, advertised: bool) {
        let plan = match (agent, advertised) {
            ("claude-acp", true) => Some(Plan::Claude),
            ("codex-acp", true) => Some(Plan::ChatGpt),
            _ => None,
        };
        let mut state = self.0.get();
        if !state.closed {
            state.plan = plan;
            state.snapshot = Snapshot::default();
            state.generation += 1;
            self.0.set(state);
        }
    }

    pub fn invalidate(&self) {
        // A sign-in change can switch accounts on the same connection.
        self.replace(None, std::iter::empty());
    }

    pub fn disconnect(&self) {
        self.0.set(State {
            closed: true,
            ..State::default()
        });
    }

    pub fn is_disconnected(&self) -> bool {
        self.0.get().closed
    }

    pub fn snapshot(&self, now: i64) -> Snapshot {
        let snapshot = self.0.get().snapshot;
        Snapshot {
            five_hours: snapshot.five_hours.current(now),
            weekly: snapshot.weekly.current(now),
        }
    }

    fn begin(&self) -> Option<u64> {
        let mut state = self.0.get();
        state.plan?;
        state.generation += 1;
        self.0.set(state);
        Some(state.generation)
    }

    fn replace(&self, generation: Option<u64>, meters: impl Iterator<Item = Meter>) {
        let mut state = self.0.get();
        let Some(plan) = state.plan else { return };
        // A notification or a second refresh may overtake an outstanding status request.
        if generation.is_some_and(|generation| generation != state.generation) {
            return;
        }
        let mut snapshot = Snapshot::default();
        let mut found_five_hours = false;
        let mut found_week = false;
        for meter in meters {
            let (limit, seen) = match (
                plan,
                meter.pool.as_ref(),
                meter.id.as_ref(),
                meter.window.as_deref(),
            ) {
                (Plan::Claude, "plan", "five_hour", Some("PT5H"))
                | (Plan::ChatGpt, "codex", "primary" | "secondary", Some("PT5H")) => {
                    (&mut snapshot.five_hours, &mut found_five_hours)
                }
                (Plan::Claude, "plan", "seven_day", Some("P7D"))
                | (Plan::ChatGpt, "codex", "primary" | "secondary", Some("P7D")) => {
                    (&mut snapshot.weekly, &mut found_week)
                }
                _ => continue,
            };
            // More than one reading for the same window is ambiguous.
            *limit = if *seen {
                Limit::default()
            } else {
                meter.limit()
            };
            *seen = true;
        }
        state.snapshot = snapshot;
        state.generation += 1;
        self.0.set(state);
    }

    pub fn update_v1(&self, update: v1::schema::QuotaStatusUpdateNotification) {
        self.replace(None, meters_v1(update.pools));
    }

    pub fn update_v2(&self, update: v2::schema::QuotaStatusUpdateNotification) {
        self.replace(None, meters_v2(update.pools));
    }

    pub async fn refresh_v1(&self, connection: &v1::ConnectionTo<Agent>) {
        let Some(generation) = self.begin() else {
            return;
        };
        let response = connection
            .send_request(v1::schema::QuotaStatusRequest::new())
            .block_task()
            .await;
        let pools = match response {
            Ok(response) => response.pools,
            Err(_) => Vec::new(),
        };
        self.replace(Some(generation), meters_v1(pools));
    }

    pub async fn refresh_v2(&self, connection: &v2::ConnectionTo<Agent>) {
        let Some(generation) = self.begin() else {
            return;
        };
        let response = connection
            .send_request(v2::schema::QuotaStatusRequest::new())
            .block_task()
            .await;
        let pools = match response {
            Ok(response) => response.pools,
            Err(_) => Vec::new(),
        };
        self.replace(Some(generation), meters_v2(pools));
    }
}

struct Meter {
    pool: std::sync::Arc<str>,
    id: std::sync::Arc<str>,
    window: Option<String>,
    used: Option<f64>,
    resets_at: Option<String>,
}

impl Meter {
    fn limit(&self) -> Limit {
        let resets_at = match &self.resets_at {
            None => None,
            Some(reset) => match DateTime::parse_from_rfc3339(reset) {
                Ok(date) => Some(date.timestamp()),
                Err(_) => return Limit::default(),
            },
        };
        Limit {
            percent_left: self
                .used
                .filter(|used| (0.0..=100.0).contains(used))
                .map(|used| 100.0 - used),
            resets_at,
        }
    }
}

fn meters_v1(pools: Vec<v1::schema::QuotaPool>) -> impl Iterator<Item = Meter> {
    pools.into_iter().flat_map(|pool| {
        pool.meters.into_iter().map(move |meter| Meter {
            pool: pool.pool_id.0.clone(),
            id: meter.meter_id.0,
            window: meter.window,
            used: meter.used_percent,
            resets_at: meter.resets_at,
        })
    })
}

fn meters_v2(pools: Vec<v2::schema::QuotaPool>) -> impl Iterator<Item = Meter> {
    pools.into_iter().flat_map(|pool| {
        pool.meters.into_iter().map(move |meter| Meter {
            pool: pool.pool_id.0.clone(),
            id: meter.meter_id.0,
            window: meter.window,
            used: meter.used_percent,
            resets_at: meter.resets_at,
        })
    })
}
