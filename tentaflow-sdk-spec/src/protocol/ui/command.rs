// =============================================================================
// File: protocol/ui/command.rs - Command discriminated union (§6.6)
// Purpose: typed side-effects shipped from addon to frontend - modals,
// toasts, navigation, focus/scroll, copy, download, confirm, form helpers,
// toast dismissal. Used both as wire message 0x0140 body and as a member of
// PanelShell.initial_commands.
// =============================================================================

use minicbor::decode::Error as DecodeError;
use minicbor::encode::{Error as EncodeError, Write};
use minicbor::{Decode, Decoder, Encode, Encoder};

use crate::protocol::control::CborMap;
use crate::protocol::value::Value;
use crate::protocol::wire_union::{count, UnionReader, UnionWriter};

use super::tokens::{DrawerSide, NavigateTarget, ScrollBehavior, Tone};

/// Allowed filename character class for Command::Download (§6.6).
fn is_valid_download_filename(s: &str) -> bool {
    if s.is_empty() || s.len() > 128 {
        return false;
    }
    s.bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'_' | b'-'))
}

/// Side-effect requested by the addon. Renderer executes synchronously when
/// possible (per §6.6 docs).
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    ShowModal {
        slot_id: String,
    },
    HideModal {
        slot_id: String,
    },
    ShowDrawer {
        slot_id: String,
        side: DrawerSide,
    },
    HideDrawer {
        slot_id: String,
    },
    Toast {
        tone: Tone,
        title: String,
        body: Option<String>,
        duration_ms: Option<u32>,
        action_label: Option<String>,
        action_id: Option<String>,
    },
    Navigate {
        panel_id: String,
        deep_link: Option<String>,
    },
    NavigateAddon {
        addon_id: String,
        panel_id: String,
    },
    NavigateExternal {
        url: String,
        target: NavigateTarget,
    },
    Focus {
        component_id: String,
    },
    Scroll {
        component_id: String,
        behavior: ScrollBehavior,
    },
    Copy {
        value: String,
    },
    Download {
        signed_url_ref: String,
        filename: String,
    },
    SetTitle {
        value: String,
    },
    Confirm {
        title: String,
        message: String,
        confirm_label: String,
        cancel_label: String,
        destructive: bool,
        on_confirm_action: Option<String>,
        on_confirm_params: Option<CborMap>,
    },
    ResetForm {
        component_id: String,
    },
    SetFormFieldValue {
        component_id: String,
        value: Value,
    },
    DismissToasts {
        tag: Option<String>,
    },
}

wire_union_meta! {
    Command => command {
        ShowModal = 0 => "show_modal" {
            slot_id = 1: "tstr",
        },
        HideModal = 1 => "hide_modal" {
            slot_id = 1: "tstr",
        },
        ShowDrawer = 2 => "show_drawer" {
            slot_id = 1: "tstr",
            side = 2: "Enum<DrawerSide>",
        },
        HideDrawer = 3 => "hide_drawer" {
            slot_id = 1: "tstr",
        },
        Toast = 4 => "toast" {
            tone = 1: "Enum<Tone>",
            title = 2: "tstr",
            body = 3: "Option<tstr>",
            duration_ms = 4: "Option<u32>",
            action_label = 5: "Option<tstr>",
            action_id = 6: "Option<tstr>",
        },
        Navigate = 5 => "navigate" {
            panel_id = 1: "tstr",
            deep_link = 2: "Option<tstr>",
        },
        NavigateAddon = 6 => "navigate_addon" {
            addon_id = 1: "tstr",
            panel_id = 2: "tstr",
        },
        NavigateExternal = 7 => "navigate_external" {
            url = 1: "tstr",
            target = 2: "Enum<NavigateTarget>",
        },
        Focus = 8 => "focus" {
            component_id = 1: "tstr",
        },
        Scroll = 9 => "scroll" {
            component_id = 1: "tstr",
            behavior = 2: "Enum<ScrollBehavior>",
        },
        Copy = 10 => "copy" {
            value = 1: "tstr",
        },
        Download = 11 => "download" {
            signed_url_ref = 1: "tstr",
            filename = 2: "tstr",
        },
        SetTitle = 12 => "set_title" {
            value = 1: "tstr",
        },
        Confirm = 13 => "confirm" {
            title = 1: "tstr",
            message = 2: "tstr",
            confirm_label = 3: "tstr",
            cancel_label = 4: "tstr",
            destructive = 5: "bool",
            on_confirm_action = 6: "Option<tstr>",
            on_confirm_params = 7: "Option<CborMap>",
        },
        ResetForm = 14 => "reset_form" {
            component_id = 1: "tstr",
        },
        SetFormFieldValue = 15 => "set_form_field_value" {
            component_id = 1: "tstr",
            value = 2: "Value",
        },
        DismissToasts = 16 => "dismiss_toasts" {
            tag = 1: "Option<tstr>",
        },
    }
}

impl<C> Encode<C> for Command {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use command as k;
        match self {
            Self::ShowModal { slot_id } => {
                let mut w = UnionWriter::new(e, k::ShowModal, 1)?;
                w.field(k::ShowModal::slot_id, slot_id, ctx)?;
                w.end()
            }
            Self::HideModal { slot_id } => {
                let mut w = UnionWriter::new(e, k::HideModal, 1)?;
                w.field(k::HideModal::slot_id, slot_id, ctx)?;
                w.end()
            }
            Self::ShowDrawer { slot_id, side } => {
                let mut w = UnionWriter::new(e, k::ShowDrawer, 2)?;
                w.field(k::ShowDrawer::slot_id, slot_id, ctx)?;
                w.field(k::ShowDrawer::side, side, ctx)?;
                w.end()
            }
            Self::HideDrawer { slot_id } => {
                let mut w = UnionWriter::new(e, k::HideDrawer, 1)?;
                w.field(k::HideDrawer::slot_id, slot_id, ctx)?;
                w.end()
            }
            Self::Toast {
                tone,
                title,
                body,
                duration_ms,
                action_label,
                action_id,
            } => {
                let mut w = UnionWriter::new(
                    e,
                    k::Toast,
                    count(
                        2,
                        &[
                            body.is_some(),
                            duration_ms.is_some(),
                            action_label.is_some(),
                            action_id.is_some(),
                        ],
                    ),
                )?;
                w.field(k::Toast::tone, tone, ctx)?;
                w.field(k::Toast::title, title, ctx)?;
                w.opt(k::Toast::body, body, ctx)?;
                w.opt(k::Toast::duration_ms, duration_ms, ctx)?;
                w.opt(k::Toast::action_label, action_label, ctx)?;
                w.opt(k::Toast::action_id, action_id, ctx)?;
                w.end()
            }
            Self::Navigate {
                panel_id,
                deep_link,
            } => {
                let mut w = UnionWriter::new(e, k::Navigate, count(1, &[deep_link.is_some()]))?;
                w.field(k::Navigate::panel_id, panel_id, ctx)?;
                w.opt(k::Navigate::deep_link, deep_link, ctx)?;
                w.end()
            }
            Self::NavigateAddon { addon_id, panel_id } => {
                let mut w = UnionWriter::new(e, k::NavigateAddon, 2)?;
                w.field(k::NavigateAddon::addon_id, addon_id, ctx)?;
                w.field(k::NavigateAddon::panel_id, panel_id, ctx)?;
                w.end()
            }
            Self::NavigateExternal { url, target } => {
                if !url.starts_with("https://") {
                    return Err(EncodeError::message(
                        "Command::NavigateExternal.url must use https:// scheme",
                    ));
                }
                let mut w = UnionWriter::new(e, k::NavigateExternal, 2)?;
                w.field(k::NavigateExternal::url, url, ctx)?;
                w.field(k::NavigateExternal::target, target, ctx)?;
                w.end()
            }
            Self::Focus { component_id } => {
                let mut w = UnionWriter::new(e, k::Focus, 1)?;
                w.field(k::Focus::component_id, component_id, ctx)?;
                w.end()
            }
            Self::Scroll {
                component_id,
                behavior,
            } => {
                let mut w = UnionWriter::new(e, k::Scroll, 2)?;
                w.field(k::Scroll::component_id, component_id, ctx)?;
                w.field(k::Scroll::behavior, behavior, ctx)?;
                w.end()
            }
            Self::Copy { value } => {
                let mut w = UnionWriter::new(e, k::Copy, 1)?;
                w.field(k::Copy::value, value, ctx)?;
                w.end()
            }
            Self::Download {
                signed_url_ref,
                filename,
            } => {
                if !is_valid_download_filename(filename) {
                    return Err(EncodeError::message(
                        "Command::Download.filename must match [a-zA-Z0-9._-]+, length 1..=128",
                    ));
                }
                let mut w = UnionWriter::new(e, k::Download, 2)?;
                w.field(k::Download::signed_url_ref, signed_url_ref, ctx)?;
                w.field(k::Download::filename, filename, ctx)?;
                w.end()
            }
            Self::SetTitle { value } => {
                let mut w = UnionWriter::new(e, k::SetTitle, 1)?;
                w.field(k::SetTitle::value, value, ctx)?;
                w.end()
            }
            Self::Confirm {
                title,
                message,
                confirm_label,
                cancel_label,
                destructive,
                on_confirm_action,
                on_confirm_params,
            } => {
                let mut w = UnionWriter::new(
                    e,
                    k::Confirm,
                    count(
                        5,
                        &[on_confirm_action.is_some(), on_confirm_params.is_some()],
                    ),
                )?;
                w.field(k::Confirm::title, title, ctx)?;
                w.field(k::Confirm::message, message, ctx)?;
                w.field(k::Confirm::confirm_label, confirm_label, ctx)?;
                w.field(k::Confirm::cancel_label, cancel_label, ctx)?;
                w.field(k::Confirm::destructive, destructive, ctx)?;
                w.opt(k::Confirm::on_confirm_action, on_confirm_action, ctx)?;
                w.opt(k::Confirm::on_confirm_params, on_confirm_params, ctx)?;
                w.end()
            }
            Self::ResetForm { component_id } => {
                let mut w = UnionWriter::new(e, k::ResetForm, 1)?;
                w.field(k::ResetForm::component_id, component_id, ctx)?;
                w.end()
            }
            Self::SetFormFieldValue {
                component_id,
                value,
            } => {
                let mut w = UnionWriter::new(e, k::SetFormFieldValue, 2)?;
                w.field(k::SetFormFieldValue::component_id, component_id, ctx)?;
                w.field(k::SetFormFieldValue::value, value, ctx)?;
                w.end()
            }
            Self::DismissToasts { tag } => {
                let mut w = UnionWriter::new(e, k::DismissToasts, count(0, &[tag.is_some()]))?;
                w.opt(k::DismissToasts::tag, tag, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for Command {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use command as k;
        let (mut r, disc) = UnionReader::begin(d, "Command")?;
        let v = match disc {
            k::ShowModal => Self::ShowModal {
                slot_id: r.req(k::ShowModal::slot_id, "slot_id", ctx)?,
            },
            k::HideModal => Self::HideModal {
                slot_id: r.req(k::HideModal::slot_id, "slot_id", ctx)?,
            },
            k::ShowDrawer => Self::ShowDrawer {
                slot_id: r.req(k::ShowDrawer::slot_id, "slot_id", ctx)?,
                side: r.req(k::ShowDrawer::side, "side", ctx)?,
            },
            k::HideDrawer => Self::HideDrawer {
                slot_id: r.req(k::HideDrawer::slot_id, "slot_id", ctx)?,
            },
            k::Toast => Self::Toast {
                tone: r.req(k::Toast::tone, "tone", ctx)?,
                title: r.req(k::Toast::title, "title", ctx)?,
                body: r.opt(k::Toast::body, ctx)?,
                duration_ms: r.opt(k::Toast::duration_ms, ctx)?,
                action_label: r.opt(k::Toast::action_label, ctx)?,
                action_id: r.opt(k::Toast::action_id, ctx)?,
            },
            k::Navigate => Self::Navigate {
                panel_id: r.req(k::Navigate::panel_id, "panel_id", ctx)?,
                deep_link: r.opt(k::Navigate::deep_link, ctx)?,
            },
            k::NavigateAddon => Self::NavigateAddon {
                addon_id: r.req(k::NavigateAddon::addon_id, "addon_id", ctx)?,
                panel_id: r.req(k::NavigateAddon::panel_id, "panel_id", ctx)?,
            },
            k::NavigateExternal => Self::NavigateExternal {
                url: r.req(k::NavigateExternal::url, "url", ctx)?,
                target: r.req(k::NavigateExternal::target, "target", ctx)?,
            },
            k::Focus => Self::Focus {
                component_id: r.req(k::Focus::component_id, "component_id", ctx)?,
            },
            k::Scroll => Self::Scroll {
                component_id: r.req(k::Scroll::component_id, "component_id", ctx)?,
                behavior: r.req(k::Scroll::behavior, "behavior", ctx)?,
            },
            k::Copy => Self::Copy {
                value: r.req(k::Copy::value, "value", ctx)?,
            },
            k::Download => Self::Download {
                signed_url_ref: r.req(k::Download::signed_url_ref, "signed_url_ref", ctx)?,
                filename: r.req(k::Download::filename, "filename", ctx)?,
            },
            k::SetTitle => Self::SetTitle {
                value: r.req(k::SetTitle::value, "value", ctx)?,
            },
            k::Confirm => Self::Confirm {
                title: r.req(k::Confirm::title, "title", ctx)?,
                message: r.req(k::Confirm::message, "message", ctx)?,
                confirm_label: r.req(k::Confirm::confirm_label, "confirm_label", ctx)?,
                cancel_label: r.req(k::Confirm::cancel_label, "cancel_label", ctx)?,
                destructive: r.req(k::Confirm::destructive, "destructive", ctx)?,
                on_confirm_action: r.opt(k::Confirm::on_confirm_action, ctx)?,
                on_confirm_params: r.opt(k::Confirm::on_confirm_params, ctx)?,
            },
            k::ResetForm => Self::ResetForm {
                component_id: r.req(k::ResetForm::component_id, "component_id", ctx)?,
            },
            k::SetFormFieldValue => Self::SetFormFieldValue {
                component_id: r.req(k::SetFormFieldValue::component_id, "component_id", ctx)?,
                value: r.value(k::SetFormFieldValue::value, "value")?,
            },
            k::DismissToasts => Self::DismissToasts {
                tag: r.opt(k::DismissToasts::tag, ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        match &v {
            Self::NavigateExternal { url, .. } if !url.starts_with("https://") => Err(
                DecodeError::message("navigate_external.url must use https:// scheme"),
            ),
            Self::Download { filename, .. } if !is_valid_download_filename(filename) => {
                Err(DecodeError::message(
                    "download.filename must match [a-zA-Z0-9._-]+, length 1..=128",
                ))
            }
            _ => Ok(v),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rt(v: Command) {
        let mut b1 = Vec::new();
        minicbor::encode(&v, &mut b1).unwrap();
        let d: Command = minicbor::decode(&b1).unwrap();
        assert_eq!(d, v);
        let mut b2 = Vec::new();
        minicbor::encode(&d, &mut b2).unwrap();
        assert_eq!(b1, b2);
    }

    #[test]
    fn all_simple_commands_roundtrip() {
        rt(Command::ShowModal {
            slot_id: "m".into(),
        });
        rt(Command::HideModal {
            slot_id: "m".into(),
        });
        rt(Command::ShowDrawer {
            slot_id: "d".into(),
            side: DrawerSide::Right,
        });
        rt(Command::HideDrawer {
            slot_id: "d".into(),
        });
        rt(Command::Navigate {
            panel_id: "main".into(),
            deep_link: Some("/x".into()),
        });
        rt(Command::Navigate {
            panel_id: "main".into(),
            deep_link: None,
        });
        rt(Command::NavigateAddon {
            addon_id: "contacts".into(),
            panel_id: "list".into(),
        });
        rt(Command::Focus {
            component_id: "input1".into(),
        });
        rt(Command::Scroll {
            component_id: "list".into(),
            behavior: ScrollBehavior::Smooth,
        });
        rt(Command::Copy {
            value: "secret-hash".into(),
        });
        rt(Command::SetTitle {
            value: "New Title".into(),
        });
        rt(Command::ResetForm {
            component_id: "form1".into(),
        });
        rt(Command::DismissToasts { tag: None });
        rt(Command::DismissToasts {
            tag: Some("upload".into()),
        });
    }

    #[test]
    fn toast_full_roundtrip() {
        rt(Command::Toast {
            tone: Tone::Success,
            title: "Saved".into(),
            body: Some("Camera 1 added".into()),
            duration_ms: Some(3000),
            action_label: Some("Undo".into()),
            action_id: Some("undo_save".into()),
        });
    }

    #[test]
    fn navigate_external_https_roundtrip() {
        rt(Command::NavigateExternal {
            url: "https://example.com/docs".into(),
            target: NavigateTarget::NewTab,
        });
    }

    #[test]
    fn navigate_external_non_https_rejected_on_encode() {
        let bad = Command::NavigateExternal {
            url: "http://example.com".into(),
            target: NavigateTarget::NewTab,
        };
        let mut buf = Vec::new();
        let res = minicbor::encode(&bad, &mut buf);
        assert!(res.is_err());
    }

    #[test]
    fn download_filename_validation() {
        rt(Command::Download {
            signed_url_ref: "ref-abc".into(),
            filename: "report_2026-05.csv".into(),
        });
        let bad = Command::Download {
            signed_url_ref: "r".into(),
            filename: "../etc/passwd".into(),
        };
        let mut buf = Vec::new();
        assert!(minicbor::encode(&bad, &mut buf).is_err());
    }

    #[test]
    fn confirm_full_roundtrip() {
        rt(Command::Confirm {
            title: "Delete camera?".into(),
            message: "Permanent.".into(),
            confirm_label: "Delete".into(),
            cancel_label: "Cancel".into(),
            destructive: true,
            on_confirm_action: Some("delete_camera".into()),
            on_confirm_params: Some(CborMap(vec![("id".into(), Value::U64(1))])),
        });
    }
}
