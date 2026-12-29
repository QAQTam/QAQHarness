use super::*;

impl AskPanel {
    pub fn new(interaction_id: String, mode: AskMode, questions: Vec<AskQuestion>) -> Self {
        let n = questions.len();
        Self {
            interaction_id,
            mode,
            questions,
            selections: vec![None; n],
            multi: vec![Vec::new(); n],
            customs: vec![String::new(); n],
            editing_custom: None,
            input: String::new(),
            focus: 0,
            option_cursor: vec![0; n],
            scroll: 0,
            error: None,
        }
    }

    pub fn option_count(&self, question_idx: usize) -> usize {
        self.questions
            .get(question_idx)
            .map(|q| q.options.len() + usize::from(q.allow_custom))
            .unwrap_or(0)
    }

    pub fn option_cursor(&self, question_idx: usize) -> usize {
        self.option_cursor
            .get(question_idx)
            .copied()
            .unwrap_or(0)
            .min(self.option_count(question_idx).saturating_sub(1))
    }

    pub fn move_option_cursor(&mut self, question_idx: usize, delta: i32) {
        let count = self.option_count(question_idx);
        if count == 0 {
            return;
        }
        let current = self.option_cursor(question_idx) as i32;
        let next = (current + delta).clamp(0, count.saturating_sub(1) as i32) as usize;
        if let Some(cursor) = self.option_cursor.get_mut(question_idx) {
            *cursor = next;
        }
    }

    /// 选项是否处于选中态（`multi` 与 `selections` 两条存储的**唯一**查询入口）。
    pub fn is_selected(&self, question_idx: usize, option_idx: usize) -> bool {
        if self.questions.get(question_idx).is_some_and(|q| q.multiple) {
            return self
                .multi
                .get(question_idx)
                .is_some_and(|picked| picked.contains(&option_idx));
        }
        self.selections
            .get(question_idx)
            .is_some_and(|value| *value == Some(option_idx))
    }

    pub fn select_option(&mut self, question_idx: usize, option_idx: usize) {
        let Some(question) = self.questions.get(question_idx) else {
            return;
        };
        if option_idx >= question.options.len() {
            return;
        }
        if question.multiple {
            self.toggle_option(question_idx, option_idx);
            return;
        }
        if let Some(selection) = self.selections.get_mut(question_idx) {
            *selection = Some(option_idx);
        }
        if let Some(custom) = self.customs.get_mut(question_idx) {
            custom.clear();
        }
        if let Some(cursor) = self.option_cursor.get_mut(question_idx) {
            *cursor = option_idx;
        }
        self.error = None;
    }

    pub fn toggle_option(&mut self, question_idx: usize, option_idx: usize) {
        let Some(question) = self.questions.get(question_idx) else {
            return;
        };
        if option_idx >= question.options.len() {
            return;
        }
        if question.multiple {
            if let Some(picked) = self.multi.get_mut(question_idx) {
                match picked.iter().position(|index| *index == option_idx) {
                    Some(position) => {
                        picked.remove(position);
                    }
                    None => {
                        picked.push(option_idx);
                        picked.sort_unstable();
                    }
                }
            }
            // 多选与自定义文本互斥：选了预设项就清掉自由输入。
            if let Some(custom) = self.customs.get_mut(question_idx) {
                custom.clear();
            }
            if let Some(cursor) = self.option_cursor.get_mut(question_idx) {
                *cursor = option_idx;
            }
            self.error = None;
            return;
        }
        if self.is_selected(question_idx, option_idx) {
            if let Some(selection) = self.selections.get_mut(question_idx) {
                *selection = None;
            }
        } else {
            self.select_option(question_idx, option_idx);
        }
    }

    pub fn is_on_custom_row(&self) -> bool {
        let Some(question) = self.questions.get(self.focus) else {
            return false;
        };
        question.allow_custom && self.option_cursor(self.focus) == question.options.len()
    }

    pub fn first_unanswered(&self) -> Option<usize> {
        (0..self.questions.len()).find(|&idx| {
            let custom = self.customs.get(idx).is_some_and(|v| !v.trim().is_empty());
            if custom {
                return false;
            }
            if self.questions.get(idx).is_some_and(|q| q.multiple) {
                return self.multi.get(idx).is_none_or(|picked| picked.is_empty());
            }
            self.selections.get(idx).and_then(|value| *value).is_none()
        })
    }

    /// 提交前检查：每个问题都必须有答案（自定义输入优先）。
    ///
    /// 返回值是 `(question_id, answers)`：多选问题带回多条标签，单选与自由文本
    /// 各一条——与协议 `AskAnswer.answers: Vec<String>` 一一对应，不在这一层
    /// 把多选压成单选（那会让用户看到自己勾了两个、后端只收到一个）。
    pub fn collect_answers(&self) -> Result<Vec<(String, Vec<String>)>, String> {
        let mut out = Vec::new();
        for (idx, q) in self.questions.iter().enumerate() {
            let custom = self.customs[idx].trim();
            if !custom.is_empty() {
                out.push((q.id.clone(), vec![custom.to_owned()]));
                continue;
            }
            if q.multiple {
                let picked: Vec<String> = self
                    .multi
                    .get(idx)
                    .map(|indices| {
                        indices
                            .iter()
                            .filter_map(|index| q.options.get(*index).cloned())
                            .collect()
                    })
                    .unwrap_or_default();
                if !picked.is_empty() {
                    out.push((q.id.clone(), picked));
                    continue;
                }
            }
            if let Some(sel) = self.selections[idx]
                && let Some(opt) = q.options.get(sel)
            {
                out.push((q.id.clone(), vec![opt.clone()]));
                continue;
            }
            if q.options.is_empty() && q.allow_custom {
                // 仅自由文本的问题。
                return Err(format!("问题 {} 需要输入", idx + 1));
            }
            return Err(format!("问题 {} 尚未作答", idx + 1));
        }
        Ok(out)
    }
}
