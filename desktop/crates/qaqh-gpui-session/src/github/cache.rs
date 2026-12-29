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
        Some(CacheEntry::Ready {
            data,
            fetched_at,
            ttl,
        }) => {
            if now.saturating_duration_since(*fetched_at) <= *ttl {
                (Some(data.clone()), false)
            } else {
                (None, false)
            }
        }
        Some(CacheEntry::Failed { .. }) | None => (None, false),
    }
}

/// 鼠标悬停触发懒加载；命中新鲜缓存、加载中或退避期内不重复请求。
pub fn request_on_hover(reference: GitHubRef, session: WeakEntity<SessionStore>, cx: &mut App) {
    request_fetch(reference, false, true, session, cx);
}

fn begin_fetch(
    reference: &GitHubRef,
    force: bool,
    notify_now: bool,
    session: &WeakEntity<SessionStore>,
    cx: &mut App,
) -> Option<GitHubCacheKey> {
    let key = reference.cache_key();
    let now = Instant::now();
    let should_fetch = {
        let cache = cx.default_global::<GitHubPreviewCache>();
        match cache.entries.get(&key) {
            Some(CacheEntry::Loading) => false,
            Some(CacheEntry::Ready {
                fetched_at, ttl, ..
            }) => force || now.saturating_duration_since(*fetched_at) > *ttl,
            Some(CacheEntry::Failed { failed_at }) => {
                force || now.saturating_duration_since(*failed_at) > FAILURE_COOLDOWN
            }
            None => true,
        }
    };
    if !should_fetch {
        return None;
    }

    cx.default_global::<GitHubPreviewCache>()
        .entries
        .insert(key.clone(), CacheEntry::Loading);
    if notify_now {
        let _ = session.update(cx, |_, cx| cx.notify());
    }
    Some(key)
}

fn request_fetch(
    reference: GitHubRef,
    force: bool,
    notify_now: bool,
    session: WeakEntity<SessionStore>,
    cx: &mut App,
) -> bool {
    let Some(key) = begin_fetch(&reference, force, notify_now, &session, cx) else {
        return false;
    };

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

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::AppContext as _;
    use qaqh_protocol::SessionId;

    use crate::github::parse_url;
    use crate::persist::Draft;

    #[gpui_kit::test]
    fn request_fetch_inside_session_update_does_not_reenter_panic(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        crate::persist_writer::isolated_test_run(|| {
            cx.update(|cx| {
                qaqh_gpui_kit::settings::init(cx);
                gpui_kit::init(cx);
                qaqh_gpui_kit::theme::init(cx);
            });
            crate::persist::load().expect("seed isolated workbench");
            let (tx, _rx) = futures::channel::mpsc::unbounded();
            let seed = SessionId::new("ses_github_reentry").expect("sid");
            let window = cx.add_window(move |window, cx| {
                SessionStore::new(
                    seed,
                    tx,
                    Draft::default(),
                    crate::blob_cache::SharedBlobCache::default(),
                    window,
                    cx,
                )
            });
            let mut ran = false;
            cx.update_window(window.into(), |root_view, _, cx| {
                let store = root_view
                    .downcast::<SessionStore>()
                    .expect("root is SessionStore");
                let gh_ref = parse_url("https://github.com/openai/codex/pull/1")
                    .expect("valid github url");
                store.update(cx, |_, cx| {
                    // Use synchronous begin_fetch so no background tokio HTTP task wakes TestScheduler.
                    let key = begin_fetch(&gh_ref, true, false, &cx.weak_entity(), cx);
                    assert!(key.is_some());
                    assert!(begin_fetch(&gh_ref, false, false, &cx.weak_entity(), cx).is_none());
                });
                ran = true;
            })
            .expect("update test window");
            assert!(ran);
        });
    }
}
