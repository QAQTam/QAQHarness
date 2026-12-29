use std::collections::HashMap;

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, ClickEvent, Div, Entity, FontWeight, SharedString, Window, div, px};
use qaqh_gpui_kit::kit::RADIUS_CONTROL;
use qaqh_gpui_kit::theme::Palette;
use qaqh_gpui_session::store::SessionRow;
use qaqh_protocol::{ActivityState, SessionId, SessionRosterRole};

use crate::daemon::DaemonStore;

pub(crate) struct TeammateNest {
    pub head: SessionId,
    pub name: String,
    pub activity: ActivityState,
}

pub(crate) fn is_teammate(row: &SessionRow) -> bool {
    matches!(
        row.roster.as_ref().map(|roster| roster.role),
        Some(SessionRosterRole::Teammate)
    )
}

pub(crate) fn nests_by_lead(rows: &[SessionRow]) -> HashMap<SessionId, Vec<TeammateNest>> {
    let mut keyed: HashMap<(SessionId, SessionId), TeammateNest> = HashMap::new();
    for row in rows {
        let Some(roster) = &row.roster else {
            continue;
        };
        if roster.role != SessionRosterRole::Teammate {
            continue;
        }
        let activity = rows
            .iter()
            .find(|item| item.id == roster.head_session_id)
            .map(|item| item.activity)
            .unwrap_or(ActivityState::Idle);
        keyed
            .entry((
                roster.lead_head_session_id.clone(),
                roster.head_session_id.clone(),
            ))
            .or_insert_with(|| TeammateNest {
                head: roster.head_session_id.clone(),
                name: roster.name.clone(),
                activity,
            });
    }
    let mut out: HashMap<SessionId, Vec<TeammateNest>> = HashMap::new();
    for ((lead, _), nest) in keyed {
        out.entry(lead).or_default().push(nest);
    }
    for nests in out.values_mut() {
        nests.sort_by(|left, right| {
            left.name
                .cmp(&right.name)
                .then_with(|| left.head.as_str().cmp(right.head.as_str()))
        });
    }
    out
}

pub(crate) struct Crumb {
    pub lead_head: SessionId,
    pub lead_title: SharedString,
    pub teammate_head: SessionId,
    pub teammate_name: SharedString,
}

pub(crate) fn crumb(
    current: &SessionId,
    rows: &[SessionRow],
    title_of: impl Fn(&SessionRow) -> SharedString,
) -> Option<Crumb> {
    let row = rows.iter().find(|row| &row.id == current)?;
    let roster = row.roster.as_ref()?;
    if roster.role != SessionRosterRole::Teammate {
        return None;
    }
    let lead_title = rows
        .iter()
        .find(|item| item.id == roster.lead_head_session_id)
        .map(&title_of)
        .unwrap_or_else(|| SharedString::from("会话"));
    Some(Crumb {
        lead_head: roster.lead_head_session_id.clone(),
        lead_title,
        teammate_head: roster.head_session_id.clone(),
        teammate_name: SharedString::from(roster.name.clone()),
    })
}

pub(crate) fn append(
    mut list: Div,
    nests: Option<&[TeammateNest]>,
    daemon: &Entity<DaemonStore>,
    active_id: Option<&SessionId>,
    t: &Palette,
) -> Div {
    let Some(nests) = nests else {
        return list;
    };
    for nest in nests {
        list = list.child(nest_row(nest, daemon, active_id == Some(&nest.head), t));
    }
    list
}

fn nest_row(
    nest: &TeammateNest,
    daemon: &Entity<DaemonStore>,
    selected: bool,
    t: &Palette,
) -> AnyElement {
    let head = nest.head.clone();
    let daemon = daemon.clone();
    let (dot, status) = status_dot(nest.activity, t);
    let tip = format!("队友 · {status}");
    let name = SharedString::from(nest.name.clone());
    div()
        .id(SharedString::from(format!("team-nest-{}", nest.head.as_str())))
        .tooltip({
            let tip = tip.clone();
            move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
            }
        })
        .ml_4()
        .mx_0p5()
        .px_2p5()
        .py_1()
        .rounded(px(RADIUS_CONTROL))
        .cursor_pointer()
        .flex()
        .items_center()
        .gap_2()
        .when(selected, |style| style.bg(t.selected).text_color(t.text))
        .when(!selected, |style| {
            style
                .text_color(t.dim)
                .hover(|hover| hover.bg(t.hover).text_color(t.text))
        })
        .on_click(move |_event: &ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
            let head = head.clone();
            let _ = daemon.update(cx, |daemon, cx| {
                daemon.select(head, window, cx);
                cx.notify();
            });
        })
        .child(
            div()
                .size(px(6.))
                .flex_shrink_0()
                .rounded_full()
                .bg(dot),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .text_sm()
                .font_weight(if selected {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .truncate()
                .child(name),
        )
        .child(
            Icon::new(IconName::Bot)
                .with_size(Size::XSmall)
                .text_color(t.faint),
        )
        .into_any_element()
}

fn status_dot(activity: ActivityState, t: &Palette) -> (gpui_kit::Hsla, &'static str) {
    match activity {
        ActivityState::Running => (t.accent, "运行中"),
        ActivityState::WaitingUser => (t.warn, "等待授权或回答"),
        ActivityState::Cancelling => (t.warn, "正在取消"),
        ActivityState::Idle => (t.faint, "空闲"),
    }
}
