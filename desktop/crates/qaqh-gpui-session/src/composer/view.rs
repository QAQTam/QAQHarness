//! 统一 Composer 岛视觉渲染（DESIGN LAW v2.0/v3.0）：
//! - 草稿态（主页）：顶部上下文条（工作区 + 仅建空会话）+ 无框 Textarea + 附件条 + 工具栏；
//! - 会话态（工作页）：封箱态或无框 Textarea + 附件条 + 工具栏（含 Git 槽位）+ 遥测底栏。

use gpui_kit::assets::IconName;
use gpui_kit::component::input::Textarea;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, IntoElement, ParentElement, Styled, div, px};
use qaqh_gpui_kit::kit::{RADIUS_CHIP, RADIUS_COMPOSER, shadow_composer, soft};
use qaqh_gpui_kit::primitives::icon_button;
use qaqh_gpui_kit::theme::Palette;
use qaqh_gpui_wire::delivery::DeliveryState;
use qaqh_protocol::MemberBackend;

use super::chrome::{
    file_chip, handoff_sealed_banner, hover_shift, image_chip, solid_round_button, status_icon,
    telemetry_footer, wrap_outer,
};
use super::{Composer, ComposerEvent, ComposerMode, draft_pickers, pickers};

fn render_attachment_strip(
    composer: &Composer,
    cx: &mut Context<Composer>,
    t: &Palette,
) -> Option<AnyElement> {
    let mut chips: Vec<AnyElement> = Vec::new();
    if composer.is_draft() {
        for (index, upload) in composer.local_uploads.iter().enumerate() {
            if upload.is_image() {
                let image = upload.image_ref();
                let open_image = image.clone();
                let open_name = upload.display_name.clone();
                let bytes = Some(upload.bytes.clone());
                let on_open = composer.on_event.clone();
                chips.push(image_chip(
                    "composer-image",
                    index,
                    &image,
                    bytes,
                    upload.display_name.as_deref(),
                    move |_, window, cx| {
                        on_open(
                            ComposerEvent::OpenLightbox {
                                image: open_image.clone(),
                                display_name: open_name.clone(),
                            },
                            window,
                            cx,
                        );
                    },
                    cx.listener(move |composer, _, _, cx| {
                        composer.remove_local_upload(index, cx);
                    }),
                    t,
                ));
            } else {
                let label = match upload.display_name.as_deref() {
                    Some(name) if !name.trim().is_empty() => format!(
                        "{name} · {}",
                        crate::attachments::format_bytes(upload.bytes.len() as u64)
                    ),
                    _ => format!(
                        "附件 · {}",
                        crate::attachments::format_bytes(upload.bytes.len() as u64)
                    ),
                };
                chips.push(file_chip(
                    "composer-attach",
                    index,
                    label,
                    cx.listener(move |composer, _, _, cx| {
                        composer.remove_local_upload(index, cx);
                    }),
                    t,
                ));
            }
        }
    } else {
        for (index, block) in composer.props.images.iter().enumerate() {
            let open_image = block.clone();
            let open_name = composer.props.attachment_names.get(&block.hash).cloned();
            let on_open = composer.on_event.clone();
            let on_remove = composer.on_event.clone();
            chips.push(image_chip(
                "composer-image",
                index,
                block,
                composer.blobs.get(&block.hash),
                composer.props.attachment_names.get(&block.hash).map(String::as_str),
                move |_, window, cx| {
                    on_open(
                        ComposerEvent::OpenLightbox {
                            image: open_image.clone(),
                            display_name: open_name.clone(),
                        },
                        window,
                        cx,
                    );
                },
                move |_, window, cx| {
                    on_remove(ComposerEvent::RemoveSessionImage(index), window, cx);
                },
                t,
            ));
        }
        for (index, reference) in composer.props.attachments.iter().enumerate() {
            let label =
                crate::attachments::file_chip_label(reference, &composer.props.attachment_names);
            let on_remove = composer.on_event.clone();
            chips.push(file_chip(
                "composer-attach",
                index,
                label,
                move |_, window, cx| {
                    on_remove(ComposerEvent::RemoveSessionAttachment(index), window, cx);
                },
                t,
            ));
        }
    }
    (!chips.is_empty()).then(|| {
        div()
            .flex()
            .flex_wrap()
            .gap_1p5()
            .px_1()
            .pb_1p5()
            .children(chips)
            .into_any_element()
    })
}

pub(crate) fn render_composer(
    composer: &Composer,
    cx: &mut Context<Composer>,
    t: &Palette,
) -> AnyElement {
    if let ComposerMode::Session {
        handoff_seal: Some(seal),
        ..
    } = &composer.props.mode
    {
        return handoff_sealed_banner(seal, composer, cx, t);
    }

    let entity = cx.entity().downgrade();
    let entity_paste = entity.clone();
    let on_event = composer.on_event.clone();
    let drop_accent = t.accent;
    let is_acp = composer.is_acp();

    let (active_glow, top_context_bar, telemetry_el) = match &composer.props.mode {
        ComposerMode::Draft {
            workspaces,
            active_workspace,
            creating,
            ..
        } => {
            let ws_popover = draft_pickers::workspace_popover(
                workspaces,
                *active_workspace,
                on_event.clone(),
                cx,
                t,
            );
            let creating_flag = *creating;
            let on_blank = on_event.clone();
            let bar = div()
                .px_3()
                .py_1p5()
                .bg(t.surface_subtle)
                .border_b_1()
                .border_color(t.border_subtle)
                .rounded_t(px(RADIUS_COMPOSER - 1.0))
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(ws_popover)
                .child(
                    div()
                        .id("startup-blank-session")
                        .role(gpui_kit::Role::Button)
                        .aria_label(if creating_flag {
                            "创建中…"
                        } else {
                            "仅建空会话"
                        })
                        .px_2()
                        .py_1()
                        .rounded(px(RADIUS_CHIP))
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_xs()
                        .text_color(t.dim)
                        .cursor_pointer()
                        .hover(|s| s.bg(t.hover).text_color(t.text))
                        .on_click(move |_, window, cx| {
                            on_blank(ComposerEvent::CreateBlankSession, window, cx);
                        })
                        .child(Icon::new(IconName::Plus).with_size(Size::XSmall))
                        .child(if creating_flag {
                            "创建中…"
                        } else {
                            "仅建空会话"
                        }),
                )
                .into_any_element();
            (creating_flag, Some(bar), None)
        }
        ComposerMode::Session {
            running, telemetry, ..
        } => (
            *running,
            None,
            telemetry.as_ref().map(|tel| telemetry_footer(tel, t)),
        ),
    };

    let strip = render_attachment_strip(composer, cx, t);

    // 工具行：左 = 附件入口 + 上传/投递态 + 错误提示；右 = 模式选择器 + 主操作圆钮。
    let mut toolbar = div().flex().items_center().gap_1p5().px_1().pt_0p5();
    let attach_tip = if is_acp {
        "外部 ACP 引擎暂不支持图片或文件附件，可拖入文件生成 @路径引用"
    } else {
        "添加图片或 UTF-8 文本附件（支持多选、拖入与粘贴）"
    };
    toolbar = toolbar.child(icon_button(
        cx,
        "composer-attach",
        IconName::Plus,
        if is_acp { t.faint } else { t.dim },
        attach_tip,
        cx.listener(|composer, _, window, cx| {
            if composer.is_acp() {
                composer.reject_acp_attachment(cx);
                return;
            }
            let handler = composer.on_event.clone();
            let picker = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: Some("选择图片或 UTF-8 文本（最大 4 MiB）".into()),
            });
            cx.spawn_in(window, async move |entity, cx| {
                if let Ok(Ok(Some(paths))) = picker.await
                    && !paths.is_empty()
                {
                    let _ = cx.update(|window, cx| {
                        let events = entity
                            .update(cx, |composer, cx| {
                                composer.handle_file_picker_paths(paths, cx)
                            })
                            .unwrap_or_default();
                        for ev in events {
                            handler(ev, window, cx);
                        }
                    });
                }
            })
            .detach();
        }),
        t,
    ));

    if composer.is_uploading() {
        toolbar = toolbar.child(status_icon(IconName::LoaderCircle, t.accent));
    }

    if let ComposerMode::Session {
        outbox_state: Some(state),
        ..
    } = &composer.props.mode
    {
        match state {
            DeliveryState::Sending => {
                toolbar = toolbar.child(status_icon(IconName::LoaderCircle, t.accent));
            }
            DeliveryState::Accepted => {
                toolbar = toolbar.child(status_icon(IconName::ReceiptText, t.accent));
            }
            DeliveryState::Succeeded => {}
            DeliveryState::Rejected | DeliveryState::Failed => {
                let on_restore = on_event.clone();
                toolbar = toolbar.child(icon_button(
                    cx,
                    "composer-restore",
                    IconName::Undo2,
                    t.warn,
                    "恢复为草稿",
                    move |_, window, cx| {
                        on_restore(ComposerEvent::RestoreOutbox, window, cx);
                    },
                    t,
                ));
            }
            DeliveryState::Uncertain => {
                let on_retry = on_event.clone();
                toolbar = toolbar.child(icon_button(
                    cx,
                    "composer-retry",
                    IconName::RotateCcw,
                    t.warn,
                    "重试原请求",
                    move |_, window, cx| {
                        on_retry(ComposerEvent::RetryOutbox, window, cx);
                    },
                    t,
                ));
            }
        }
    }

    let error_msg = composer
        .local_error
        .clone()
        .or_else(|| match &composer.props.mode {
            ComposerMode::Session {
                operation_error, ..
            } => operation_error.clone(),
            ComposerMode::Draft { .. } => None,
        });
    if let Some(error) = error_msg {
        let on_clear = on_event.clone();
        let entity_clear = entity.clone();
        toolbar = toolbar.child(icon_button(
            cx,
            "composer-error",
            IconName::CircleAlert,
            t.bad,
            error,
            move |_, window, cx| {
                let _ = entity_clear.update(cx, |composer, cx| {
                    composer.local_error = None;
                    cx.notify();
                });
                on_clear(ComposerEvent::ClearError, window, cx);
            },
            t,
        ));
    }

    toolbar = toolbar.child(div().flex_1());

    match &composer.props.mode {
        ComposerMode::Draft { acp_agents, .. } => {
            if let MemberBackend::Acp { agent_id } = &composer.props.backend {
                toolbar = toolbar
                    .child(draft_pickers::hosted_hint(agent_id, acp_agents, t))
                    .child(draft_pickers::backend_popover(
                        &composer.props.backend,
                        acp_agents,
                        on_event.clone(),
                        cx,
                        t,
                    ));
            } else {
                toolbar = toolbar
                    .child(draft_pickers::backend_popover(
                        &composer.props.backend,
                        acp_agents,
                        on_event.clone(),
                        cx,
                        t,
                    ))
                    .child(pickers::model_popover(composer, on_event.clone(), cx, t))
                    .children(pickers::effort_popover(composer, on_event.clone(), cx, t))
                    .child(pickers::tools_popover(composer, on_event.clone(), cx, t));
            }
        }
        ComposerMode::Session {
            acp_options,
            git_slot,
            ..
        } => {
            toolbar = match &composer.props.backend {
                MemberBackend::Acp { .. } => {
                    let on_mode = on_event.clone();
                    let on_opt = on_event.clone();
                    toolbar.child(crate::acp_controls::render(
                        &composer.props.backend,
                        acp_options.as_ref(),
                        move |mode_id, window, cx| {
                            on_mode(ComposerEvent::SetAcpMode(mode_id), window, cx);
                        },
                        move |config_id, value, window, cx| {
                            on_opt(
                                ComposerEvent::SetAcpConfigOption { config_id, value },
                                window,
                                cx,
                            );
                        },
                        cx,
                        t,
                    ))
                }
                MemberBackend::NativeSession => toolbar
                    .child(pickers::model_popover(composer, on_event.clone(), cx, t))
                    .children(pickers::effort_popover(composer, on_event.clone(), cx, t))
                    .child(pickers::tools_popover(composer, on_event.clone(), cx, t)),
            };
            if let Some(slot) = git_slot.as_ref() {
                toolbar = toolbar.children(slot(t, cx));
            }
        }
    }

    match &composer.props.mode {
        ComposerMode::Session { running: true, .. } => {
            let on_cancel = on_event.clone();
            toolbar = toolbar.child(solid_round_button(
                cx,
                "composer-stop",
                IconName::Square,
                t.bad,
                t.on_accent,
                hover_shift(t.bad, t, 0.06),
                "停止当前生成",
                "停止当前生成",
                false,
                move |_, window, cx| {
                    on_cancel(ComposerEvent::CancelTurn, window, cx);
                },
            ));
        }
        ComposerMode::Session {
            running: false,
            block_reason,
            ..
        } => {
            if let Some(reason) = *block_reason {
                toolbar = toolbar.child(icon_button(
                    cx,
                    "composer-blocked",
                    IconName::CircleAlert,
                    t.warn,
                    reason,
                    cx.listener(|_, _, _, _| {}),
                    t,
                ));
            }
            let entity_send = entity.clone();
            let on_send = on_event.clone();
            toolbar = toolbar.child(solid_round_button(
                cx,
                "composer-send",
                IconName::ArrowUp,
                t.accent,
                t.on_accent,
                t.accent_hover,
                "发送消息",
                "发送消息",
                block_reason.is_some(),
                move |_, window, cx| {
                    let ev = entity_send
                        .update(cx, |composer, cx| composer.prepare_submit(cx))
                        .ok()
                        .flatten();
                    if let Some(ev) = ev {
                        on_send(ev, window, cx);
                    }
                },
            ));
        }
        ComposerMode::Draft { creating, .. } => {
            let empty_draft = composer.input.read(cx).value().trim().is_empty()
                && composer.local_uploads.is_empty();
            let send_disabled = empty_draft || *creating || composer.local_staging_count > 0;
            let entity_send = entity.clone();
            let on_send = on_event.clone();
            toolbar = toolbar.child(solid_round_button(
                cx,
                "composer-send",
                if *creating {
                    IconName::LoaderCircle
                } else {
                    IconName::ArrowUp
                },
                t.accent,
                t.on_accent,
                t.accent_hover,
                "发送首条消息并创建对话",
                "发送消息",
                send_disabled,
                move |_, window, cx| {
                    let ev = entity_send
                        .update(cx, |composer, cx| composer.prepare_submit(cx))
                        .ok()
                        .flatten();
                    if let Some(ev) = ev {
                        on_send(ev, window, cx);
                    }
                },
            ));
        }
    }

    let card = div()
        .flex()
        .flex_col()
        .rounded(px(RADIUS_COMPOSER))
        .bg(t.card)
        .border_1()
        .border_color(if active_glow {
            soft(t.accent, 0.26)
        } else if composer.is_draft() {
            t.border
        } else {
            t.border_subtle
        })
        .shadow(shadow_composer(t, active_glow))
        .drag_over::<gpui_kit::ExternalPaths>(move |style, _, _, _| {
            style.border_color(drop_accent).bg(soft(drop_accent, 0.05))
        })
        .on_drop::<gpui_kit::ExternalPaths>(cx.listener(
            |composer, paths: &gpui_kit::ExternalPaths, window, cx| {
                composer.handle_external_paths(&paths.0, window, cx);
            },
        ))
        .children(top_context_bar)
        .child(
            div()
                .px_2p5()
                .pt_2()
                .pb_1p5()
                .flex()
                .flex_col()
                .child(
                    Textarea::new(&composer.input)
                        .accessibility_id("composer-input")
                        .aria_label("消息输入框")
                        .appearance(false)
                        .bordered(false)
                        .on_paste(move |item, window, cx| {
                            entity_paste
                                .update(cx, |composer, cx| composer.handle_paste(item, window, cx))
                                .unwrap_or(false)
                        }),
                )
                .children(strip)
                .child(toolbar),
        )
        .children(telemetry_el)
        .into_any_element();

    wrap_outer(composer, card)
}
