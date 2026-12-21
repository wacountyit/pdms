// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
//! What the planned documents would set off once imported (spec §3.6): the
//! statuses the scheduler would give them and the reminders its next run
//! would send. Mirrors the planner: only Active documents are managed, and an
//! Expired one gets no reminders.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

use super::check::PlannedRow;
use crate::Core;
use crate::documents::DocumentStatus;
use crate::error::CoreResult;
use crate::notifications::rules::{self, DueEvent};
use crate::schedule;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Forecast {
    pub overdue: usize,
    pub expired: usize,
    pub renewal_due: usize,
    /// Reminders the next send hour would bring, in all.
    pub reminders: usize,
    /// The same, by the documents' owner.
    pub reminders_by_owner: BTreeMap<String, usize>,
}

pub async fn forecast(
    core: &Core,
    planned: &[PlannedRow],
    now: DateTime<Utc>,
) -> CoreResult<Forecast> {
    let cfg = &core.config().notifications;
    let today = schedule::local_today(now, core.config().timezone());
    let all_rules = rules::load_all(&core.db).await?;
    let mut f = Forecast::default();
    for p in planned {
        if p.status != DocumentStatus::Active || p.archive || p.imported_before {
            continue;
        }
        let m = &p.metadata;
        let status = schedule::evaluate_status(
            DocumentStatus::Active,
            p.next_review_date,
            m.renewal_date,
            m.expiration_date,
            today,
            cfg.renewal_due_days,
        )
        .unwrap_or(DocumentStatus::Active);
        match status {
            DocumentStatus::Overdue => f.overdue += 1,
            DocumentStatus::Expired => {
                f.expired += 1;
                continue;
            }
            DocumentStatus::RenewalDue => f.renewal_due += 1,
            _ => {}
        }
        for (event, due) in [
            (DueEvent::Review, p.next_review_date),
            (DueEvent::Renewal, m.renewal_date),
            (DueEvent::Expiration, m.expiration_date),
        ] {
            let Some(due) = due else { continue };
            // A new document has no rules of its own yet.
            let (rules, _) = rules::effective(&all_rules, Uuid::nil(), m.document_type_id, event);
            for rule in rules {
                if schedule::latest_trigger(
                    due,
                    &rule.offsets_days,
                    rule.overdue_repeat_days,
                    today,
                    cfg.stale_after_days,
                )
                .is_some()
                {
                    f.reminders += 1;
                    *f.reminders_by_owner
                        .entry(p.owner_name.clone())
                        .or_default() += 1;
                }
            }
        }
    }
    Ok(f)
}
