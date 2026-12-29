use super::*;
use ratatui::crossterm::event::{KeyCode, KeyModifiers};

fn confirm_close(session_id: &str) -> Overlay {
    Overlay::Confirm {
        action: ConfirmAction::CloseTab(session_id.into()),
    }
}

fn attach(session_id: &str) -> Overlay {
    Overlay::AttachPath {
        input: Vec::new(),
        cursor: 0,
        session_id: session_id.into(),
    }
}

fn attach_with_path(session_id: &str, path: &str) -> Overlay {
    Overlay::AttachPath {
        input: path.chars().collect(),
        cursor: path.chars().count(),
        session_id: session_id.into(),
    }
}

/// 与 `overlay_key` 的 Enter 分支同款取值（从 `AttachPath` 的字段直接构造提交）。
fn submit_of(ov: &Overlay) -> Option<AttachSubmit> {
    match ov {
        Overlay::AttachPath {
            input, session_id, ..
        } => Overlay::attach_submit(input, session_id),
        _ => None,
    }
}

/// 附件提交的目标 session_id 只能来自 overlay 自己（纯函数半边）。
///
/// 证伪方式：把 `attach_submit` 的目标换成别的来源（活动标签 / 空串）→ 第一条
/// 断言变红。**注意**：这条只锁「提交语义」；「Enter 分支真的把 overlay 的 session_id
/// 交出去」由下面的 `enter_uploads_to_the_overlays_own_session_id_not_the_active_tab`
/// 走全链路锁住（那条才是能证伪原缺陷的）。
#[test]
fn attach_submit_targets_its_own_session_id() {
    let submit = submit_of(&attach_with_path("a", "/tmp/shot.png")).expect("非空路径应提交");
    let (target, path) = submit.into_parts();
    assert_eq!(target, "a", "目标 session_id 必须取 overlay 存的那个");
    assert_eq!(path, "/tmp/shot.png");

    // 空 / 纯空白路径不提交（沿用旧行为）。
    assert!(submit_of(&attach("a")).is_none());
    assert!(submit_of(&attach_with_path("a", "   ")).is_none());
    // 路径两端空白被去掉。
    assert_eq!(
        submit_of(&attach_with_path("a", "  /tmp/x.png ")).map(|s| s.into_parts()),
        Some(("a".to_string(), "/tmp/x.png".to_string()))
    );
}

/// 剪枝判据与提交目标必须自洽：切到别的标签后 `AttachPath` 已被剪掉，不存在
/// 「提交到别的标签」的窗口；只要它还在，目标就恒为自己那个 session_id。
///
/// 证伪方式：把 `bound_session_id()` 对 `AttachPath` 改回 `None`（审查给过的备选
/// 方案），或把剪枝改回 no-op——`overlays.is_empty()` 立刻变红。
#[test]
fn attach_target_and_pruning_agree_on_the_session_id() {
    let mut overlays = vec![attach_with_path("a", "/tmp/x.png")];
    assert_eq!(
        submit_of(&overlays[0]).map(|s| s.into_parts().0),
        Some("a".to_string())
    );

    prune_session_id_bound_overlays(&mut overlays, Some("b"));
    assert!(
        overlays.is_empty(),
        "切到别的标签后 AttachPath 必须被剪掉：{overlays:?}"
    );
    assert!(
        overlays.iter().filter_map(submit_of).next().is_none(),
        "没有 overlay 就没有可提交的目标"
    );
}

// ───────── 阻断 1（PR #20 第二轮复审）：Enter 分支的全链路 ─────────

/// 从消息通道里取出上传结果的归属 session_id（等后台任务投递）。
async fn upload_session_id(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<AppMsg>,
) -> Option<String> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Some(AppMsg::Action(ActionResult::Uploaded { session_id, .. })) => {
                    return Some(session_id);
                }
                Some(_) => continue,
                None => return None,
            }
        }
    })
    .await
    .expect("上传任务应在 5s 内投递结果")
}

fn test_app_with_tabs(
    session_ids: &[&str],
    active: usize,
) -> (App, tokio::sync::mpsc::UnboundedReceiver<AppMsg>) {
    let (mut app, rx) = App::new_for_test();
    for session_id in session_ids {
        app.tabs.push((*session_id).to_string());
        app.sessions.insert(
            (*session_id).to_string(),
            SessionState::new((*session_id).to_string()),
        );
    }
    app.active = active;
    (app, rx)
}

/// 负向断言：在给定窗口内**不得**出现上传结果。
///
/// 不能只 `try_recv()` 一下——上传任务是 spawn 出去的，立刻查空会假绿。
async fn assert_no_upload(rx: &mut tokio::sync::mpsc::UnboundedReceiver<AppMsg>, ms: u64) {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(ms);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            return;
        }
        match tokio::time::timeout(left, rx.recv()).await {
            Err(_) | Ok(None) => return,
            Ok(Some(AppMsg::Action(ActionResult::Uploaded { session_id, .. }))) => {
                panic!("不该起上传任务，却收到 session_id={session_id} 的上传结果")
            }
            Ok(Some(_)) => continue,
        }
    }
}

/// **阻断 1 的回归**：走 `overlay_key` 的 Enter 分支（经 `App::handle` 的完整
/// 派发），overlay 绑 A、活动标签是 B，上传目标必须是 **A**。
///
/// 证伪方式：把上传目标改回「提交那一刻的活动标签」（旧行为：`upload_attachment`
/// 内部查 `active_session_id()`）→ 本测试读到 `Uploaded { session_id: "B" }`，断言立刻变红。
/// 路径用一个不存在的文件：读取失败的分支同样会把归属 session_id 原样回传，因此断言
/// 不依赖网络，也不需要真 daemon。
#[tokio::test]
async fn enter_uploads_to_the_overlays_own_session_id_not_the_active_tab() {
    let (mut app, mut rx) = test_app_with_tabs(&["A", "B"], 1);
    app.overlays
        .push(attach_with_path("A", "/nonexistent/qaqh-test-attach.png"));

    app.handle(AppMsg::Key(KeyEvent::new(
        KeyCode::Enter,
        KeyModifiers::NONE,
    )));

    assert!(app.overlays.is_empty(), "Enter 后 AttachPath 应关闭");
    assert_eq!(
        upload_session_id(&mut rx).await.as_deref(),
        Some("A"),
        "上传目标必须是 overlay 自己的 session_id（A），而不是活动标签（B）"
    );
}

/// 空路径：Enter 照样关闭 overlay，但不起上传任务（沿用旧行为）。
#[tokio::test]
async fn enter_on_an_empty_path_closes_without_uploading() {
    let (mut app, mut rx) = test_app_with_tabs(&["A"], 0);
    app.overlays.push(attach("A"));

    app.handle(AppMsg::Key(KeyEvent::new(
        KeyCode::Enter,
        KeyModifiers::NONE,
    )));

    assert!(app.overlays.is_empty(), "空路径也要关掉 overlay");
    assert_no_upload(&mut rx, 200).await;
}

/// 防线之一（上轮新增、此前零覆盖）：目标会话已关闭 → 可见提示 + 不起上传任务。
#[tokio::test]
async fn enter_on_a_closed_target_session_toasts_and_skips_upload() {
    let (mut app, mut rx) = test_app_with_tabs(&["B"], 0);
    app.overlays.push(attach_with_path("gone", "/tmp/x.png"));

    app.handle(AppMsg::Key(KeyEvent::new(
        KeyCode::Enter,
        KeyModifiers::NONE,
    )));

    assert!(app.overlays.is_empty());
    assert!(
        app.toasts
            .back()
            .is_some_and(|t| t.text.contains("附件目标会话已关闭")),
        "必须给出可见提示：{:?}",
        app.toasts
    );
    assert_no_upload(&mut rx, 200).await;
}

/// 防线之二（上轮新增、此前零覆盖）：上传成功但目标会话已消失 → 报错而不是静默丢弃。
#[test]
fn upload_result_for_a_vanished_session_is_visible() {
    let (mut app, _rx) = App::new_for_test();
    app.handle(AppMsg::Action(ActionResult::Uploaded {
        session_id: "gone".into(),
        path: "/tmp/x.png".into(),
        result: Ok(crate::protocol::ContentHash::from_hex(&"0".repeat(64)).expect("content hash")),
    }));
    assert!(
        app.toasts
            .back()
            .is_some_and(|t| t.text.contains("目标会话已关闭")),
        "上传成功但会话没了也必须可见：{:?}",
        app.toasts
    );
}

/// 上传结果按 session_id 归属：活动标签是 B，结果带 session_id A → 附件落在 A 的 composer。
#[test]
fn upload_result_lands_on_the_session_id_it_carries() {
    let (mut app, _rx) = test_app_with_tabs(&["A", "B"], 1);
    app.handle(AppMsg::Action(ActionResult::Uploaded {
        session_id: "A".into(),
        path: "/tmp/shot.png".into(),
        result: Ok(crate::protocol::ContentHash::from_hex(&"0".repeat(64)).expect("content hash")),
    }));
    assert_eq!(
        app.sessions["A"].composer.attachments.len(),
        1,
        "附件必须落在 session_id A 的会话上"
    );
    assert_eq!(
        app.sessions["B"].composer.attachments.len(),
        0,
        "活动标签 B 不该拿到附件"
    );
}

/// 回归：切标签后，绑在旧 session_id 上的 overlay 必须消失。
///
/// 证伪方式：去掉 `prune_overlays_for_active_session_id()` 的调用（旧行为）——此时
/// `Confirm(CloseTab("a"))` 会留在栈里，切到标签 b 后按 `y` 仍然关闭 a。
/// 本测试直接锁住「切换后旧 session_id 的 overlay 不在了」这个不变量。
#[test]
fn session_id_bound_overlays_do_not_survive_a_tab_switch() {
    let mut overlays = vec![
        confirm_close("a"),
        Overlay::Settings(crate::app::settings::SettingsState::default()),
        attach("a"),
    ];
    prune_session_id_bound_overlays(&mut overlays, Some("b"));
    assert_eq!(
        overlays.len(),
        1,
        "旧 session_id 的确认/附件 overlay 必须被清掉：{overlays:?}"
    );
    assert!(
        matches!(overlays[0], Overlay::Settings(_)),
        "全局 overlay 不许被误伤：{overlays:?}"
    );
}

/// 反方向：目标就是同一个 session_id 时不清；没有活动标签（首页）时 session_id 绑定的一律作废。
#[test]
fn pruning_is_session_id_scoped_not_a_blanket_clear() {
    let mut same = vec![confirm_close("a"), attach("a")];
    prune_session_id_bound_overlays(&mut same, Some("a"));
    assert_eq!(same.len(), 2, "同 session_id 的 overlay 不该被清：{same:?}");

    let mut home = vec![confirm_close("a"), Overlay::Help];
    prune_session_id_bound_overlays(&mut home, None);
    assert_eq!(
        home.len(),
        1,
        "首页没有 session_id，绑定的 overlay 作废：{home:?}"
    );
    assert!(matches!(home[0], Overlay::Help));
}

/// 多层栈 + 连续切换（审查建议 5）：全局层按**原相对顺序**留下，且栈顶必须是
/// 全局层——渲染与按键路由都取 `overlays.last()`，绝不能让一个过期的确认层
/// 接管按键。
#[test]
fn pruning_keeps_global_layers_in_order() {
    let mut overlays = vec![
        Overlay::Settings(crate::app::settings::SettingsState::default()),
        confirm_close("a"),
        Overlay::Help,
        attach("a"),
    ];
    prune_session_id_bound_overlays(&mut overlays, Some("b"));
    assert_eq!(overlays.len(), 2, "只剩两个全局层：{overlays:?}");
    assert!(
        matches!(overlays[0], Overlay::Settings(_)),
        "相对顺序不变：{overlays:?}"
    );
    assert!(
        matches!(overlays[1], Overlay::Help),
        "相对顺序不变：{overlays:?}"
    );
    assert!(
        overlays
            .last()
            .is_some_and(|o| o.bound_session_id().is_none()),
        "栈顶必须是全局 overlay：{overlays:?}"
    );

    // 连续切换（b → a → 无标签）不会把已经作废的层捞回来。
    prune_session_id_bound_overlays(&mut overlays, Some("a"));
    prune_session_id_bound_overlays(&mut overlays, None);
    assert_eq!(overlays.len(), 2, "全局层始终在：{overlays:?}");
    assert!(matches!(overlays[1], Overlay::Help));
}

/// 判据本身（这是「别一刀切」的可执行说明）：哪些算 session_id 绑定、哪些算全局。
#[test]
fn bound_session_id_classifies_overlays() {
    assert_eq!(confirm_close("a").bound_session_id(), Some("a"));
    assert_eq!(
        Overlay::Confirm {
            action: ConfirmAction::DeleteSession("x".into())
        }
        .bound_session_id(),
        Some("x")
    );
    assert_eq!(
        Overlay::Confirm {
            action: ConfirmAction::ArchiveSession("y".into())
        }
        .bound_session_id(),
        Some("y")
    );
    assert_eq!(attach("s").bound_session_id(), Some("s"));

    assert_eq!(
        Overlay::Settings(crate::app::settings::SettingsState::default()).bound_session_id(),
        None,
        "设置页是全局 overlay"
    );
    assert_eq!(Overlay::Help.bound_session_id(), None);
    assert_eq!(
        Overlay::SessionList {
            selected: 0,
            show_archived: false,
            pick: None,
        }
        .bound_session_id(),
        None,
        "会话列表是 daemon 全局的，不属于某个标签"
    );
    assert_eq!(
        Overlay::CwdInput {
            input: Vec::new(),
            cursor: 0
        }
        .bound_session_id(),
        None,
        "/new 的工作区输入此时还没有 session_id"
    );
}

/// 账号卡片的导航键**不得**写回入口时的克隆：那会盖掉同一拍里
/// `account_ops` 刚写进去的流程状态（登录看起来像没发生）。
#[test]
fn account_navigation_keeps_the_flow_state() {
    use crate::app::account::{AccountKind, AccountState, Flow};

    let (mut app, _rx) = App::new_for_test();
    let mut state = AccountState::new(AccountKind::ChatGptPlan);
    state.flow = Flow::Pending {
        id: "f_1".into(),
        deadline_ms: u64::MAX,
    };
    app.overlays.push(Overlay::Account(state));

    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
    match app.overlays.last() {
        Some(Overlay::Account(state)) => {
            assert_eq!(
                state.flow,
                Flow::Pending {
                    id: "f_1".into(),
                    deadline_ms: u64::MAX
                },
                "导航键不得清掉进行中的流程"
            );
            assert_eq!(state.scroll, 8);
        }
        other => panic!("账号 overlay 被换掉了：{other:?}"),
    }

    // 流程已结束（没有本终端发起的 id）时按 c：给提示，**不**瞎发 cancel
    // ——那可能取消别的客户端发起的登录。
    if let Some(Overlay::Account(state)) = app.overlays.last_mut() {
        state.flow = Flow::Idle;
    }
    app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
    match app.overlays.last() {
        Some(Overlay::Account(state)) => {
            assert!(
                state
                    .notice
                    .as_deref()
                    .unwrap_or_default()
                    .contains("没有本终端发起"),
                "notice = {:?}",
                state.notice
            );
        }
        other => panic!("账号 overlay 被换掉了：{other:?}"),
    }

    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.overlays.is_empty());
}
// ── 管理台分组与工作区选择 ──

/// `SessionSummary` 夹具（V3：`session_id`/`workspace_id` 都是 newtype，无 `.meta`）。
fn list_entry(session_id: &str, workspace_id: Option<&str>) -> SessionSummary {
    SessionSummary {
        session_id: SessionId::new(session_id).expect("session id"),
        title: None,
        workspace_id: workspace_id.map(|id| WorkspaceId::new(id).expect("workspace id")),
        cwd: None,
        archived: false,
        model_selection: None,
        tool_mode: crate::protocol::ToolMode::Standard,
        custom_tools: Vec::new(),
        settings_revision: 0,
        handoff_from: None,
        backend: MemberBackend::NativeSession,
        activity: ActivityState::Idle,
        created_at_ms: 1,
        updated_at_ms: 2,
        roster: None,
    }
}

fn workspace(id: &str, path: &str) -> crate::protocol::WorkspaceEntry {
    crate::protocol::WorkspaceEntry {
        id: crate::protocol::WorkspaceId::new(id).expect("workspace id"),
        path: path.into(),
        title: String::new(),
        order: 0,
        session_ids: Vec::new(),
        missing_dir: false,
    }
}

/// 注册表非空 → 按组归行；注册表查无此 id / 未分组 → 「未分组」组收尾。
#[test]
fn manager_rows_group_by_workspace_registry() {
    let (mut app, _rx) = App::new_for_test();
    app.session_list_cache = vec![
        list_entry("a", Some("w1")),
        list_entry("b", None),
        list_entry("c", Some("w2")),
        list_entry("d", Some("ghost")), // 注册表里没有 → 未分组
    ];
    app.workspaces = vec![workspace("w1", "D:/p1"), workspace("w2", "D:/p2")];

    let rows = app.manager_rows(false);
    let summary: Vec<String> = rows
        .iter()
        .map(|row| match *row {
            ManagerRow::Group { workspace } => match workspace {
                Some(i) => format!("group:{}", app.workspaces[i].id),
                None => "group:ungrouped".into(),
            },
            ManagerRow::Session { list_index } => {
                format!(
                    "session:{}",
                    app.session_list_cache[list_index].session_id.as_str()
                )
            }
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            "group:w1",
            "session:a",
            "group:w2",
            "session:c",
            "group:ungrouped",
            "session:b",
            "session:d",
        ]
    );
}

/// 注册表为空（旧 daemon / 未拉到）→ 平面列表，与旧版完全一致。
#[test]
fn manager_rows_degrade_to_flat_list_without_registry() {
    let (mut app, _rx) = App::new_for_test();
    app.session_list_cache = vec![list_entry("a", None), list_entry("b", Some("w1"))];
    let rows = app.manager_rows(false);
    assert!(matches!(rows[0], ManagerRow::Session { list_index: 0 }));
    assert!(matches!(rows[1], ManagerRow::Session { list_index: 1 }));
}

/// 选择决议：Move 含「未分组」= Detach；SetCwd 不提供未分组且拒绝 missing_dir。
#[test]
fn resolve_workspace_pick_matches_daemon_axes() {
    let (mut app, _rx) = App::new_for_test();
    let mut missing = workspace("w2", "D:/gone");
    missing.missing_dir = true;
    app.workspaces = vec![workspace("w1", "D:/p1"), missing];

    assert_eq!(
        app.resolve_workspace_pick(WorkspacePickAction::Move, 0),
        Some(WorkspacePickTarget::Move {
            workspace_id: crate::protocol::WorkspaceId::new("w1").expect("workspace id")
        })
    );
    assert_eq!(
        app.resolve_workspace_pick(WorkspacePickAction::Move, 2),
        Some(WorkspacePickTarget::Detach),
        "Move 的第 len 项 = 未分组"
    );
    assert_eq!(
        app.resolve_workspace_pick(WorkspacePickAction::Move, 3),
        None,
        "越界 = None"
    );
    assert_eq!(
        app.resolve_workspace_pick(WorkspacePickAction::SetCwd, 0),
        Some(WorkspacePickTarget::SetCwd {
            path: "D:/p1".into()
        })
    );
    assert_eq!(
        app.resolve_workspace_pick(WorkspacePickAction::SetCwd, 1),
        None,
        "missing_dir 拒迁运行目录"
    );
    assert_eq!(
        app.resolve_workspace_pick(WorkspacePickAction::SetCwd, 2),
        None,
        "SetCwd 没有未分组候选"
    );
}
