//! GitHub 悬停预览全局缓存：按对象状态分频 TTL + 失败冷却防抖。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui_kit::{App, Global, WeakEntity};

use crate::store::SessionStore;

use super::runner::fetch_card;
use super::types::{GitHubCacheKey, GitHubCardData, GitHubRef};

const FAILURE_COOLDOWN: Duration = Duration::from_secs(12);

enum CacheEntry {
    Loading,
    Ready {
        data: GitHubCardData,
        fetched_at: Instant,
        ttl: Duration,
    },
    Failed {
        failed_at: Instant,
    },
}

#[derive(Default)]
pub struct GitHubPreviewCache {
    entries: HashMap<GitHubCacheKey, CacheEntry>,
}

impl Global for GitHubPreviewCache {}

/// 读取当前缓存快照:`(已加载且未过期的数据, 是否正在加载)`。
pub fn snapshot(cx: &App, reference: &GitHubRef) -> (Option<GitHubCardData>, bool) {
    let Some(cache) = cx.try_global::<GitHubPreviewCache>() else {
        return (None, false);
    };
    let now = Instant::now();
    match cache.entries.get(&reference.cache_key()) {
        Some(CacheEntry::Loading) => (None, true),
        Some(CacheEntry::Ready { data, fetched_at, ttl }) => {
            if now.saturating_duration_since(*fetched_at) <= *ttl {
                (Some(data.clone()), false)
            } else {
                (None, false)
            }
        }
        Some(CacheEntry::Failed { .. }) | None => (None, false),
    }
}

/// 判断指定引用是否需要立即发起抓取（跳过加载中、未过期与退避期）。
pub fn is_due(cx: &App, reference: &GitHubRef) -> bool {
    let Some(cache) = cx.try_global::<GitHubPreviewCache>() else {
        return true;
    };
    let now = Instant::now();
    match cache.entries.get(&reference.cache_key()) {
        Some(CacheEntry::Loading) => false,
        Some(CacheEntry::Ready { fetched_at, ttl, .. }) => {
            now.saturating_duration_since(*fetched_at) > *ttl
        }
        Some(CacheEntry::Failed { failed_at }) => {
            now.saturating_duration_since(*failed_at) > FAILURE_COOLDOWN
        }
        None => true,
    }
}

/// 鼠标悬停触发懒加载；命中新鲜缓存、加载中或退避期内不重复请求。
pub fn request_on_hover(
    reference: GitHubRef,
    session: WeakEntity<SessionStore>,
    cx: &mut App,
) {
    request_fetch_inner(reference, false, true, session, cx);
}

/// 发起抓取（不在当前调用栈同步 `session.update`，可安全在 `SessionStore` 更新或渲染期调用）。
/// `force = true` 时忽略 TTL 与退避冷却，仅跳过已在加载中的同一条目。
pub fn request_fetch(
    reference: GitHubRef,
    force: bool,
    session: WeakEntity<SessionStore>,
    cx: &mut App,
) -> bool {
    request_fetch_inner(reference, force, false, session, cx)
}

fn request_fetch_inner(
    reference: GitHubRef,
    force: bool,
    notify_now: bool,
    session: WeakEntity<SessionStore>,
    cx: &mut App,
) -> bool {
    let key = reference.cache_key();
    let now = Instant::now();
    let should_fetch = {
        let cache = cx.default_global::<GitHubPreviewCache>();
        match cache.entries.get(&key) {
            Some(CacheEntry::Loading) => false,
            Some(CacheEntry::Ready { fetched_at, ttl, .. }) => {
                force || now.saturating_duration_since(*fetched_at) > *ttl
            }
            Some(CacheEntry::Failed { failed_at }) => {
                force || now.saturating_duration_since(*failed_at) > FAILURE_COOLDOWN
            }
            None => true,
        }
    };
    if !should_fetch {
        return false;
    }

    cx.default_global::<GitHubPreviewCache>()
        .entries
        .insert(key.clone(), CacheEntry::Loading);
    if notify_now {
        let _ = session.update(cx, |_, cx| cx.notify());
    }

    let reference_for_fetch = reference.clone();
    cx.spawn(async move |cx| {
        let fetched = fetch_card(&reference_for_fetch, cx).await;
        let _ = cx.update(|cx| {
            let entry = match fetched {
                Ok(data) => {
                    let ttl = data.cache_ttl();
                    CacheEntry::Ready {
                        data,
                        fetched_at: Instant::now(),
                        ttl,
                    }
                }
                Err(()) => CacheEntry::Failed {
                    failed_at: Instant::now(),
                },
            };
            cx.default_global::<GitHubPreviewCache>()
                .entries
                .insert(key, entry);
            let _ = session.update(cx, |_, cx| cx.notify());
            cx.refresh_windows();
        });
    })
    .detach();
    true
}

// gpui_platform_macos::headless() requires the main thread and CFRunLoopRun does not exit on cx.quit().
#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use gpui_kit::{AppContext as _, WindowOptions};
    use qaqh_protocol::SessionId;

    use crate::github::parse_url;
    use crate::persist::Draft;

    #[test]
    fn request_fetch_inside_session_update_does_not_reenter_panic() {
        crate::persist_writer::isolated_test_run(|| {
            let finished = Arc::new(AtomicBool::new(false));
            let flag = finished.clone();
            gpui_kit::platform::headless().run(move |cx| {
                qaqh_gpui_kit::settings::init(cx);
                gpui_kit::init(cx);
                qaqh_gpui_kit::theme::init(cx);
                crate::persist::load().expect("seed isolated workbench");
                let (tx, rx) = futures::channel::mpsc::unbounded();
                let seed = SessionId::new("ses_github_reentry").expect("sid");
                let open_task = cx.open_window(WindowOptions::default(), move |window, cx| {
                    cx.new(|cx| {
                        SessionStore::new(
                            seed,
                            tx,
                            Draft::default(),
                            crate::blob_cache::SharedBlobCache::default(),
                            window,
                            cx,
                        )
                    })
                });
                let flag = flag.clone();
                cx.spawn(async move |cx| {
                    let _keep_channel_open = rx;
                    let window = open_task.await.expect("headless open_window");
                    let _ = cx.update_window(window.into(), |root_view, _, cx| {
                        let store = root_view
                            .downcast::<SessionStore>()
                            .expect("root is SessionStore");
                        let gh_ref = parse_url("https://github.com/openai/codex/pull/1")
                            .expect("valid github url");
                        store.update(cx, |_, cx| {
                            let started = request_fetch(gh_ref, true, cx.weak_entity(), cx);
                            assert!(started);
                        });
                        flag.store(true, Ordering::SeqCst);
                    });
                    let _ = cx.update(|cx| cx.quit());
                })
                .detach();
            });
            assert!(finished.load(Ordering::SeqCst));
        });
    }
}
