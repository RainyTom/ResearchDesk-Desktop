use super::*;
use rd_core::{LimitUnit, RateWindow};

fn expired(window: &RateWindow, now: u64) -> bool {
    window.resets_at.is_some_and(|t| t <= now)
}
fn last_read(window: &RateWindow) -> bool {
    window.resets_at.is_none()
}
fn remaining(row: &RateWindow) -> String {
    if row.unit == LimitUnit::Percent {
        format!("{}%", row.remaining)
    } else {
        format!("{} / {}", compact(row.remaining), compact(row.limit))
    }
}
pub(super) fn window_text(row: &RateWindow, now: u64) -> String {
    if expired(row, now) {
        return tr!("Expired", "已过期").into();
    }
    if last_read(row) {
        return trf!("Last read {}", "上次读取 {}", remaining(row));
    }
    remaining(row)
}
fn period(minutes: u32) -> String {
    if minutes % 1440 == 0 {
        trf!("{} d", "{} 天", minutes / 1440)
    } else if minutes % 60 == 0 {
        trf!("{} h", "{} 小时", minutes / 60)
    } else {
        trf!("{minutes} min", "{minutes} 分钟")
    }
}
fn reset_text(t: u64) -> Option<String> {
    let utc = time::OffsetDateTime::from_unix_timestamp(i64::try_from(t).ok()?).ok()?;
    let offset = time::UtcOffset::local_offset_at(utc).ok();
    let when = utc.to_offset(offset.unwrap_or(time::UtcOffset::UTC));
    let zone = if offset.is_some() {
        tr!("local", "本地")
    } else {
        "UTC"
    };
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02} {zone}",
        when.year(),
        when.month() as u8,
        when.day(),
        when.hour(),
        when.minute()
    ))
}

pub(super) fn allowance_label(m: Option<&TurnMetrics>, now: u64) -> String {
    let plan = m.and_then(|v| v.plan);
    // A window with a future reset is still live. A receipt without one is only
    // the last read, however long the session runs. Windows that were never
    // reported stay missing below instead of reading as zero.
    let live = m.and_then(|v| {
        v.limits.iter().find(|q| {
            q.limit > 0 && q.unit == LimitUnit::Percent && q.resets_at.is_some_and(|t| t > now)
        })
    });
    let read = m.and_then(|v| {
        v.limits
            .iter()
            .find(|q| q.limit > 0 && q.unit == LimitUnit::Percent && last_read(q))
    });
    match (plan, live, read) {
        (Some(p), Some(q), _) => format!("{p} · {}", remaining(q)),
        (None, Some(q), _) => trf!("{} left", "余 {}", remaining(q)),
        (Some(p), None, Some(q)) => {
            format!(
                "{p} · {}",
                trf!("last read {}", "上次读取 {}", remaining(q))
            )
        }
        (None, None, Some(q)) => trf!("last read {} left", "上次读取余 {}", remaining(q)),
        (Some(p), None, None) => p.to_string(),
        _ => tr!("Usage", "额度").to_string(),
    }
}
pub(super) fn allowance_details(ui: &mut Ui, m: Option<&TurnMetrics>, now: u64) {
    ui.label(kit::emphasis(Card::Quota.name(), 16.));
    measurement(
        ui,
        tr!("Subscription", "订阅方案"),
        m.and_then(|v| v.plan).unwrap_or(unknown()),
    );
    let mut any = false;
    for q in m
        .into_iter()
        .flat_map(|m| m.limits.iter())
        .filter(|q| q.limit > 0 && q.remaining <= q.limit)
    {
        any = true;
        let name = match q.unit {
            LimitUnit::Percent => tr!("Remaining", "剩余额度"),
            LimitUnit::Requests => tr!("Requests left", "剩余请求数"),
            LimitUnit::Tokens => tr!("Tokens left", "剩余 token"),
            LimitUnit::InputTokens => tr!("Input left", "输入余量"),
            LimitUnit::OutputTokens => tr!("Output left", "输出余量"),
        };
        ui.separator();
        let window = q.minutes.map(period);
        let label = window
            .as_ref()
            .map_or_else(|| name.to_string(), |span| format!("{span} · {name}"));
        measurement(ui, &label, window_text(q, now));
        if !expired(q, now) {
            let fraction = q.remaining as f32 / q.limit as f32;
            let color = if fraction < 0.15 {
                ui.visuals().warn_fg_color
            } else {
                ui.visuals().hyperlink_color
            };
            ui.add(
                egui::ProgressBar::new(fraction)
                    .desired_height(6.)
                    .fill(color),
            );
        }
        if let Some(text) = q.resets_at.and_then(reset_text) {
            kit::muted(ui, &trf!("Resets {text}", "重置时间：{text}"));
        }
    }
    if !any {
        measurement(ui, tr!("Allowance", "可用额度"), unknown());
    }
    ui.separator();
    kit::muted(
        ui,
        tr!(
            "Last response only. A rate limit is not a balance. No account is queried separately.",
            "仅展示本轮服务回执。速率上限不代表账户余额，不另行请求账户信息。"
        ),
    );
}
