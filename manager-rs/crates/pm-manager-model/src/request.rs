//! 요청 이름과 인자에서 `Call` 하나 읽기 (`Call::name`·`Call::args` 의 거꾸로). 뒤쪽이 요청 본문을 읽는 유일한 자리다.

use crate::api::{Call, Edits, NewProject};
use serde_json::Value;

/// 요청이 `Call` 이 아닌 까닭.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestShape {
    /// 화면이 부르는 이름 가운데 하나가 아니다.
    UnknownName,
    /// 인자 개수나 형이 `Call::args` 꼴과 다르다.
    WrongArgs,
}

/// `apply_new` 인자 수(dest, harness, name, prefix, area, owner, prefix_ack).
const APPLY_NEW_ARGS: usize = 7;

fn text(value: &Value) -> Result<String, RequestShape> {
    value.as_str().map(str::to_string).ok_or(RequestShape::WrongArgs)
}

fn flag(value: &Value) -> Result<bool, RequestShape> {
    value.as_bool().ok_or(RequestShape::WrongArgs)
}

/// 인자 개수가 `count` 와 정확히 같을 때만 그 인자들.
fn exactly(args: &[Value], count: usize) -> Result<&[Value], RequestShape> {
    if args.len() == count { Ok(args) } else { Err(RequestShape::WrongArgs) }
}

fn one_text(args: &[Value]) -> Result<String, RequestShape> {
    text(&exactly(args, 1)?[0])
}

fn two_texts(args: &[Value]) -> Result<(String, String), RequestShape> {
    let args = exactly(args, 2)?;
    Ok((text(&args[0])?, text(&args[1])?))
}

fn texts(value: &Value) -> Result<Vec<String>, RequestShape> {
    value.as_array().ok_or(RequestShape::WrongArgs)?.iter().map(text).collect()
}

fn text_and_argv(args: &[Value]) -> Result<(String, Vec<String>), RequestShape> {
    let args = exactly(args, 2)?;
    Ok((text(&args[0])?, texts(&args[1])?))
}

/// `conf_save` 의 고친 값 — 값은 글이나 null(줄 지움), 키 차례는 받은 차례다.
fn edits(value: &Value) -> Result<Edits, RequestShape> {
    let mut edits = Edits::default();
    for (key, value) in value.as_object().ok_or(RequestShape::WrongArgs)? {
        let value = match value {
            Value::Null => None,
            Value::String(text) => Some(text.clone()),
            _ => return Err(RequestShape::WrongArgs),
        };
        edits.set(key, value);
    }
    Ok(edits)
}

fn new_project(args: &[Value]) -> Result<NewProject, RequestShape> {
    let args = exactly(args, APPLY_NEW_ARGS)?;
    Ok(NewProject {
        dest: text(&args[0])?,
        harness: text(&args[1])?,
        name: text(&args[2])?,
        prefix: text(&args[3])?,
        area: text(&args[4])?,
        owner: text(&args[5])?,
        prefix_ack: text(&args[6])?,
    })
}

impl Call {
    /// `name()`·`args()` 의 거꾸로. 인자 개수와 형이 `args()` 꼴과 정확히 같아야 한다(참거짓 칸은 JSON bool, 글 칸은 JSON 글,
    /// `conf_save` 값은 글이나 null). 모르는 이름은 인자를 보지 않고 `UnknownName` 이다.
    pub fn from_request(name: &str, args: &[Value]) -> Result<Call, RequestShape> {
        let no_args = |call: Call| exactly(args, 0).map(|_| call);
        match name {
            "list_projects" => no_args(Call::ListProjects),
            "adapter_matrix" => no_args(Call::AdapterMatrix),
            "pick_folder" => no_args(Call::PickFolder),
            "apply_defaults" => no_args(Call::ApplyDefaults),
            "add_project" => one_text(args).map(|path| Call::AddProject { path }),
            "remove_project" => one_text(args).map(|path| Call::RemoveProject { path }),
            "session_list" => one_text(args).map(|path| Call::SessionList { path }),
            "conf_keys" => one_text(args).map(|path| Call::ConfKeys { path }),
            "conf_values" => one_text(args).map(|path| Call::ConfValues { path }),
            "update_preview" => one_text(args).map(|path| Call::UpdatePreview { path }),
            "update_apply" => one_text(args).map(|path| Call::UpdateApply { path }),
            "update_check" => one_text(args).map(|path| Call::UpdateCheck { path }),
            "adapters" => one_text(args).map(|path| Call::Adapters { path }),
            "status" => {
                let args = exactly(args, 4)?;
                Ok(Call::Status {
                    path: text(&args[0])?,
                    with_board: flag(&args[1])?,
                    with_adapters: flag(&args[2])?,
                    with_remote: flag(&args[3])?,
                })
            }
            "run" => text_and_argv(args).map(|(path, argv)| Call::Run { path, argv }),
            "preview" => text_and_argv(args).map(|(path, argv)| Call::Preview { path, argv }),
            "ticket_list" => {
                let args = exactly(args, 2)?;
                Ok(Call::TicketList { path: text(&args[0])?, ended: flag(&args[1])? })
            }
            "ticket_show" => {
                let args = exactly(args, 3)?;
                Ok(Call::TicketShow { path: text(&args[0])?, id: text(&args[1])?, links: flag(&args[2])? })
            }
            "conf_save" => {
                let args = exactly(args, 2)?;
                Ok(Call::ConfSave { path: text(&args[0])?, updates: edits(&args[1])? })
            }
            "conf_reset" => two_texts(args).map(|(path, key)| Call::ConfReset { path, key }),
            "delegate_models" => two_texts(args).map(|(path, harness)| Call::DelegateModels { path, harness }),
            "upstream_set" => two_texts(args).map(|(path, value)| Call::UpstreamSet { path, value }),
            "adapter_accept" => two_texts(args).map(|(path, relpath)| Call::AdapterAccept { path, relpath }),
            "apply_new" => new_project(args).map(Call::ApplyNew),
            _ => Err(RequestShape::UnknownName),
        }
    }
}
