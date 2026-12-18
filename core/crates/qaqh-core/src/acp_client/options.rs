
use agent_client_protocol::v1::schema::{
    SessionConfigKind, SessionConfigOption, SessionConfigOptionCategory,
    SessionConfigSelectOptions, SessionModeState,
};
use qaqh_protocol::{
    AcpConfigOptionView, AcpModeOptionView, AcpModeStateView, AcpOptionCategory,
    AcpOptionKindView, AcpSelectChoiceView, AcpSessionOptionsView,
};

pub(crate) fn mode_state_view(state: &SessionModeState) -> AcpModeStateView {
    AcpModeStateView {
        current_mode_id: state.current_mode_id.to_string(),
        available_modes: state
            .available_modes
            .iter()
            .map(|mode| AcpModeOptionView {
                id: mode.id.to_string(),
                name: mode.name.clone(),
                description: mode.description.clone(),
            })
            .collect(),
    }
}

pub(crate) fn config_options_view(options: &[SessionConfigOption]) -> Vec<AcpConfigOptionView> {
    options.iter().map(config_option_view).collect()
}

fn category_view(category: Option<&SessionConfigOptionCategory>) -> AcpOptionCategory {
    match category {
        Some(SessionConfigOptionCategory::Mode) => AcpOptionCategory::Mode,
        Some(SessionConfigOptionCategory::Model) => AcpOptionCategory::Model,
        Some(SessionConfigOptionCategory::ThoughtLevel) => AcpOptionCategory::ThoughtLevel,
        _ => AcpOptionCategory::Other,
    }
}

fn config_option_view(option: &SessionConfigOption) -> AcpConfigOptionView {
    let kind = match &option.kind {
        SessionConfigKind::Select(select) => {
            let mut choices = Vec::new();
            match &select.options {
                SessionConfigSelectOptions::Ungrouped(items) => {
                    choices.extend(items.iter().map(|item| AcpSelectChoiceView {
                        value: item.value.to_string(),
                        name: item.name.clone(),
                        description: item.description.clone(),
                        group: None,
                    }));
                }
                SessionConfigSelectOptions::Grouped(groups) => {
                    for group in groups {
                        choices.extend(group.options.iter().map(|item| AcpSelectChoiceView {
                            value: item.value.to_string(),
                            name: item.name.clone(),
                            description: item.description.clone(),
                            group: Some(group.name.clone()),
                        }));
                    }
                }
                _ => {}
            }
            AcpOptionKindView::Select {
                current_value: select.current_value.to_string(),
                options: choices,
            }
        }
        SessionConfigKind::Boolean(boolean) => AcpOptionKindView::Boolean {
            current_value: boolean.current_value,
        },
        _ => AcpOptionKindView::Boolean {
            current_value: false,
        },
    };
    AcpConfigOptionView {
        id: option.id.to_string(),
        name: option.name.clone(),
        description: option.description.clone(),
        category: category_view(option.category.as_ref()),
        kind,
    }
}

pub(crate) fn compose_options(
    modes: Option<AcpModeStateView>,
    config_options: Vec<AcpConfigOptionView>,
) -> AcpSessionOptionsView {
    AcpSessionOptionsView {
        modes,
        config_options,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SessionOptionsCache {
    pub modes: Option<AcpModeStateView>,
    pub config_options: Vec<AcpConfigOptionView>,
}

impl SessionOptionsCache {
    pub fn view(&self) -> AcpSessionOptionsView {
        compose_options(self.modes.clone(), self.config_options.clone())
    }

    pub fn set_modes(&mut self, state: &SessionModeState) {
        self.modes = Some(mode_state_view(state));
    }

    pub fn set_current_mode(&mut self, mode_id: String) {
        if let Some(modes) = self.modes.as_mut() {
            modes.current_mode_id = mode_id;
        }
    }

    pub fn set_config_options(&mut self, options: &[SessionConfigOption]) {
        self.config_options = config_options_view(options);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::v1::schema::{
        SessionConfigBoolean, SessionConfigId, SessionConfigSelectOption,
        SessionConfigValueId, SessionMode, SessionModeId,
    };

    #[test]
    fn mode_state_maps_ids_and_names() {
        let state = SessionModeState::new(
            SessionModeId::new("code"),
            vec![SessionMode::new(SessionModeId::new("ask"), "Ask")],
        );
        let view = mode_state_view(&state);
        assert_eq!(view.current_mode_id, "code");
        assert_eq!(view.available_modes.len(), 1);
        assert_eq!(view.available_modes[0].id, "ask");
        assert_eq!(view.available_modes[0].name, "Ask");
    }

    #[test]
    fn config_options_map_select_and_boolean_with_categories() {
        let model = SessionConfigOption::select(
            SessionConfigId::new("model"),
            "Model",
            SessionConfigValueId::new("m1"),
            vec![
                SessionConfigSelectOption::new(SessionConfigValueId::new("m1"), "Model 1"),
                SessionConfigSelectOption::new(SessionConfigValueId::new("m2"), "Model 2"),
            ],
        )
        .category(SessionConfigOptionCategory::Model);
        let boolean = SessionConfigOption::new(
            SessionConfigId::new("auto"),
            "Auto",
            SessionConfigKind::Boolean(SessionConfigBoolean::new(true)),
        );
        let view = config_options_view(&[model, boolean]);
        assert_eq!(view.len(), 2);
        assert_eq!(view[0].category, AcpOptionCategory::Model);
        match &view[0].kind {
            AcpOptionKindView::Select {
                current_value,
                options,
            } => {
                assert_eq!(current_value, "m1");
                assert_eq!(options.len(), 2);
            }
            other => panic!("expected Select, got {other:?}"),
        }
        assert_eq!(view[1].category, AcpOptionCategory::Other);
        assert!(matches!(
            view[1].kind,
            AcpOptionKindView::Boolean {
                current_value: true
            }
        ));
    }

    #[test]
    fn grouped_select_options_preserve_group_names() {
        let group = agent_client_protocol::v1::schema::SessionConfigSelectGroup::new(
            agent_client_protocol::v1::schema::SessionConfigGroupId::new("fast"),
            "Fast",
            vec![SessionConfigSelectOption::new(
                SessionConfigValueId::new("m1"),
                "Model 1",
            )],
        );
        let option = SessionConfigOption::select(
            SessionConfigId::new("model"),
            "Model",
            SessionConfigValueId::new("m1"),
            vec![group],
        );
        let view = config_options_view(&[option]);
        match &view[0].kind {
            AcpOptionKindView::Select { options, .. } => {
                assert_eq!(options[0].group.as_deref(), Some("Fast"));
            }
            other => panic!("expected Select, got {other:?}"),
        }
    }

    #[test]
    fn cache_tracks_mode_and_option_updates() {
        let mut cache = SessionOptionsCache::default();
        cache.set_modes(&SessionModeState::new(
            SessionModeId::new("code"),
            vec![SessionMode::new(SessionModeId::new("code"), "Code")],
        ));
        cache.set_current_mode("ask".to_string());
        assert_eq!(cache.view().modes.expect("modes").current_mode_id, "ask");
        assert!(!cache.view().is_empty());
    }
}
