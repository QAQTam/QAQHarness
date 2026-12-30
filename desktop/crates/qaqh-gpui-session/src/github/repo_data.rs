//! 全屏 GitHub 工作台的仓库级数据面状态（PRs / Issues / Releases）、筛选、选中与 AI 会话发起。

use std::time::{Duration, Instant};

use gpui_kit::component::input::{InputState, TextareaState};
use gpui_kit::{AppContext as _, Context, Entity, Window};
use qaqh_github::types::{
    IssueComment, IssueDetail, IssueFilter, IssueSummary, PullDetail, PullFile, PullFilter,
    PullListItem, PullReview, ReleaseDetail, RepoSlug,
};

use crate::store::{SessionNavEvent, SessionStore};

use super::runner::GhAuthStatus;

pub(super) const LIST_TTL: Duration = Duration::from_secs(60);
const MAX_HANDOFF_BODY: usize = 6000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GitHubWorkbenchTab {
    #[default]
    Actions,
    Pulls,
    Issues,
    Releases,
}

impl GitHubWorkbenchTab {
    pub const ALL: [Self; 4] = [Self::Actions, Self::Pulls, Self::Issues, Self::Releases];

    pub fn label(self) -> &'static str {
        match self {
            Self::Actions => "Actions",
            Self::Pulls => "PRs",
            Self::Issues => "Issues",
            Self::Releases => "Releases",
        }
    }
}

#[derive(Default)]
pub struct RepoWorkbenchState {
    pub active_tab: GitHubWorkbenchTab,
    pub repo_slug: Option<RepoSlug>,

    pub pull_filter: PullFilter,
    pub pulls: Vec<PullListItem>,
    pub pulls_loading: bool,
    pub pulls_fault: Option<String>,
    pub pulls_fetched_at: Option<Instant>,
    pub selected_pull: Option<u64>,
    pub pull_detail: Option<PullDetail>,
    pub pull_files: Vec<PullFile>,
    pub pull_reviews: Vec<PullReview>,
    pub pull_detail_loading: bool,
    pub pull_detail_fault: Option<String>,
    pub(super) pulls_gen: u64,
    pub(super) pull_detail_gen: u64,

    pub issue_filter: IssueFilter,
    pub issues: Vec<IssueSummary>,
    pub issues_loading: bool,
    pub issues_fault: Option<String>,
    pub issues_fetched_at: Option<Instant>,
    pub selected_issue: Option<u64>,
    pub issue_detail: Option<IssueDetail>,
    pub issue_comments: Vec<IssueComment>,
    pub issue_detail_loading: bool,
    pub issue_detail_fault: Option<String>,
    pub(super) issues_gen: u64,
    pub(super) issue_detail_gen: u64,

    pub creating_issue: bool,
    pub write_busy: bool,
    pub write_notice: Option<String>,
    pub issue_title_input: Option<Entity<InputState>>,
    pub issue_body_input: Option<Entity<TextareaState>>,
    pub comment_input: Option<Entity<TextareaState>>,

    pub releases: Vec<ReleaseDetail>,
    pub releases_loading: bool,
    pub releases_fault: Option<String>,
    pub releases_fetched_at: Option<Instant>,
    pub selected_release: Option<u64>,
    /// 深链 tag。列表空闲后对上 id 并清除。
    pub(super) pending_release_tag: Option<String>,
    pub(super) releases_gen: u64,
}

impl RepoWorkbenchState {
    pub(super) fn reset_for_repo(&mut self, next: Option<RepoSlug>) {
        self.repo_slug = next;
        self.pulls.clear();
        self.pulls_loading = false;
        self.pulls_fault = None;
        self.pulls_fetched_at = None;
        self.selected_pull = None;
        self.pull_detail = None;
        self.pull_files.clear();
        self.pull_reviews.clear();
        self.pull_detail_loading = false;
        self.pull_detail_fault = None;
        self.pulls_gen = self.pulls_gen.wrapping_add(1);
        self.pull_detail_gen = self.pull_detail_gen.wrapping_add(1);

        self.issues.clear();
        self.issues_loading = false;
        self.issues_fault = None;
        self.issues_fetched_at = None;
        self.selected_issue = None;
        self.issue_detail = None;
        self.issue_comments.clear();
        self.issue_detail_loading = false;
        self.issue_detail_fault = None;
        self.creating_issue = false;
        self.write_notice = None;
        self.issues_gen = self.issues_gen.wrapping_add(1);
        self.issue_detail_gen = self.issue_detail_gen.wrapping_add(1);

        self.releases.clear();
        self.releases_loading = false;
        self.releases_fault = None;
        self.releases_fetched_at = None;
        self.selected_release = None;
        self.pending_release_tag = None;
        self.releases_gen = self.releases_gen.wrapping_add(1);
    }

    pub fn active_tab_loading(&self) -> bool {
        match self.active_tab {
            GitHubWorkbenchTab::Actions => false,
            GitHubWorkbenchTab::Pulls => self.pulls_loading || self.pull_detail_loading,
            GitHubWorkbenchTab::Issues => {
                self.issues_loading || self.issue_detail_loading || self.write_busy
            }
            GitHubWorkbenchTab::Releases => self.releases_loading,
        }
    }
}

pub(super) fn pulse_slug(store: &SessionStore) -> Option<RepoSlug> {
    store
        .github
        .pulse
        .snapshot
        .as_ref()
        .and_then(|snap| RepoSlug::parse(&snap.repo.name_with_owner).ok())
}

pub(super) fn auth_ready(store: &SessionStore) -> bool {
    store
        .github
        .auth_status
        .as_ref()
        .is_some_and(GhAuthStatus::is_ready)
}

fn clip_handoff(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    let head: String = text.chars().take(max_chars).collect();
    format!("{head}\n…(truncated)")
}

impl SessionStore {
    pub fn set_github_wb_tab(&mut self, tab: GitHubWorkbenchTab, cx: &mut Context<Self>) {
        if self.github.repo.active_tab == tab {
            return;
        }
        self.github.repo.active_tab = tab;
        self.ensure_github_repo_tab_loaded(cx);
        cx.notify();
    }

    pub fn set_github_pull_filter(&mut self, filter: PullFilter, cx: &mut Context<Self>) {
        if self.github.repo.pull_filter == filter {
            return;
        }
        self.github.repo.pull_filter = filter;
        self.github.repo.pulls_fetched_at = None;
        self.github.repo.selected_pull = None;
        self.github.repo.pull_detail = None;
        self.github.repo.pull_files.clear();
        self.github.repo.pull_reviews.clear();
        if let Some(slug) = pulse_slug(self) {
            self.start_pulls_fetch(slug, cx);
        }
        cx.notify();
    }

    pub fn select_github_pull(&mut self, number: u64, cx: &mut Context<Self>) {
        self.github.repo.selected_pull = Some(number);
        self.github.repo.pull_detail = None;
        self.github.repo.pull_files.clear();
        self.github.repo.pull_reviews.clear();
        self.github.repo.pull_detail_fault = None;
        if let Some(slug) = pulse_slug(self) {
            self.start_pull_detail_fetch(slug, number, cx);
        }
        cx.notify();
    }

    pub fn set_github_issue_filter(&mut self, filter: IssueFilter, cx: &mut Context<Self>) {
        if self.github.repo.issue_filter == filter {
            return;
        }
        self.github.repo.issue_filter = filter;
        self.github.repo.issues_fetched_at = None;
        self.github.repo.selected_issue = None;
        self.github.repo.issue_detail = None;
        self.github.repo.issue_comments.clear();
        if let Some(slug) = pulse_slug(self) {
            self.start_issues_fetch(slug, cx);
        }
        cx.notify();
    }

    pub fn select_github_issue(&mut self, number: u64, cx: &mut Context<Self>) {
        self.github.repo.creating_issue = false;
        self.github.repo.selected_issue = Some(number);
        self.github.repo.issue_detail = None;
        self.github.repo.issue_comments.clear();
        self.github.repo.issue_detail_fault = None;
        self.github.repo.write_notice = None;
        if let Some(slug) = pulse_slug(self) {
            self.start_issue_detail_fetch(slug, number, cx);
        }
        cx.notify();
    }

    pub fn select_github_release(&mut self, id: u64, cx: &mut Context<Self>) {
        self.github.repo.pending_release_tag = None;
        self.github.repo.selected_release = Some(id);
        cx.notify();
    }

    pub fn ensure_github_issue_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.github.repo.issue_title_input.is_none() {
            self.github.repo.issue_title_input =
                Some(cx.new(|cx| InputState::new(window, cx).placeholder("Issue 标题")));
        }
        if self.github.repo.issue_body_input.is_none() {
            self.github.repo.issue_body_input = Some(cx.new(|cx| {
                TextareaState::new(window, cx).placeholder("描述问题、复现步骤或期望行为…")
            }));
        }
        if self.github.repo.comment_input.is_none() {
            self.github.repo.comment_input =
                Some(cx.new(|cx| TextareaState::new(window, cx).placeholder("添加评论…")));
        }
    }

    pub fn toggle_create_issue_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_github_issue_inputs(window, cx);
        self.github.repo.creating_issue = !self.github.repo.creating_issue;
        self.github.repo.write_notice = None;
        cx.notify();
    }

    pub fn handoff_github_issue_to_ai(&mut self, cx: &mut Context<Self>) {
        let Some(issue) = self.github.repo.issue_detail.as_ref() else {
            return;
        };
        let labels = issue
            .labels
            .iter()
            .map(|l| l.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let mut prompt = format!(
            "请分析并处理 GitHub Issue #{}：{}\n\n- 状态：{}\n- 作者：@{}\n- 标签：{}\n- 链接：{}\n\n## 描述\n{}\n",
            issue.number,
            issue.title,
            issue.state.label(),
            issue.author,
            if labels.is_empty() { "无" } else { &labels },
            issue.html_url,
            clip_handoff(&issue.body, MAX_HANDOFF_BODY),
        );
        if !self.github.repo.issue_comments.is_empty() {
            prompt.push_str("\n## 讨论摘要\n");
            for c in self.github.repo.issue_comments.iter().take(10) {
                prompt.push_str(&format!(
                    "- **@{}**: {}\n",
                    c.author,
                    clip_handoff(&c.body, 800)
                ));
            }
        }
        prompt.push_str("\n请先定位相关代码与根因，提出最小改动方案，并在确认后执行修复与验证。");
        cx.emit(SessionNavEvent::StartSessionWithPrompt {
            from_session_id: self.session_id.clone(),
            title: Some(format!("Issue #{} · {}", issue.number, issue.title)),
            prompt,
        });
    }

    pub fn handoff_github_pull_to_ai(&mut self, cx: &mut Context<Self>) {
        let Some(pr) = self.github.repo.pull_detail.as_ref() else {
            return;
        };
        let mut prompt = format!(
            "请 Review GitHub PR #{}：{}\n\n- 分支：`{} -> {}`\n- 状态：{:?}\n- 改动：`+{} -{}`, {} 个文件\n- 链接：{}\n\n## 描述\n{}\n",
            pr.number,
            pr.title,
            pr.head_ref,
            pr.base_ref,
            pr.state,
            pr.additions,
            pr.deletions,
            pr.changed_files,
            pr.html_url,
            clip_handoff(&pr.body, MAX_HANDOFF_BODY),
        );
        if !self.github.repo.pull_files.is_empty() {
            prompt.push_str("\n## 变更文件\n");
            for f in self.github.repo.pull_files.iter().take(30) {
                prompt.push_str(&format!(
                    "- `{}` [{}] (+{} -{})\n",
                    f.filename, f.status, f.additions, f.deletions
                ));
            }
        }
        if !self.github.repo.pull_reviews.is_empty() {
            prompt.push_str("\n## 现有 Review\n");
            for r in self.github.repo.pull_reviews.iter().take(10) {
                prompt.push_str(&format!(
                    "- **@{}** [{}]{}\n",
                    r.author,
                    r.state.label(),
                    if r.body.trim().is_empty() {
                        String::new()
                    } else {
                        format!(": {}", clip_handoff(&r.body, 500))
                    }
                ));
            }
        }
        prompt
            .push_str("\n请重点审查正确性、边界条件、并发/安全风险与测试覆盖，按严重度列出问题。");
        cx.emit(SessionNavEvent::StartSessionWithPrompt {
            from_session_id: self.session_id.clone(),
            title: Some(format!("Review PR #{} · {}", pr.number, pr.title)),
            prompt,
        });
    }
}
