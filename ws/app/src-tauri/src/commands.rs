//! Tauri commands: the whole surface the UI can reach.
//!
//! Every command is a thin translation into a `ws-core` call. Errors come back
//! as strings because that is all a webview can render; the typed errors stay
//! on the Rust side where they can be matched on.

use crate::state::AppState;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use tauri::State;
use tauri::ipc::Channel;
use ws_context::{
    BackendId, ContextView, ConvId, EventKind, HelperEntry, ModelCapabilities, ModelInfo, ModelRef,
    MsgId, MsgStatus, Part, Role, ThinkingMode,
};
use ws_core::{Profile, TurnEvent};
use ws_secrets::{Secret, SecretStore};

type CmdResult<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn conv_id(s: &str) -> CmdResult<ConvId> {
    ConvId::from_str(s).map_err(|_| format!("not a conversation id: {s}"))
}

fn msg_id(s: &str) -> CmdResult<MsgId> {
    MsgId::from_str(s).map_err(|_| format!("not a message id: {s}"))
}

// ---- wire shapes ------------------------------------------------------

/// A conversation as the sidebar needs it.
#[derive(Debug, Serialize)]
pub struct ConversationSummary {
    pub id: String,
    pub title: String,
    pub backend: String,
    pub model_id: String,
}

/// A message as the thread renders it. Deliberately not the canonical
/// `Message`: the UI has no use for provider-native blocks, and shipping them
/// into a webview would be a way for signed payloads to leak into a log.
#[derive(Debug, Serialize)]
pub struct ThreadMessage {
    pub id: String,
    pub role: String,
    pub text: String,
    /// Human-readable reasoning, when the model produced any.
    pub reasoning: Option<String>,
    pub status: String,
    pub failure_reason: Option<String>,
    pub model_id: Option<String>,
    /// How many siblings this message has, and which one it is. Drives the
    /// branch navigator; `total` is 1 when there is no branch here.
    pub branch_index: u32,
    pub branch_total: u32,
    /// The skill this message ran, shown collapsed rather than as text.
    pub skill: Option<SkillUseDto>,
    /// Tools an assistant message asked for.
    pub tool_calls: Vec<ToolCallDto>,
    /// What those tools returned, on a `tool` message.
    pub tool_results: Vec<ToolResultDto>,
}

#[derive(Debug, Serialize)]
pub struct SkillUseDto {
    pub name: String,
    pub instructions: String,
}

#[derive(Debug, Serialize)]
pub struct ToolCallDto {
    pub call_id: String,
    pub name: String,
    pub args: String,
}

#[derive(Debug, Serialize)]
pub struct ToolResultDto {
    pub call_id: String,
    pub text: String,
    pub is_error: bool,
    /// The files this call changed: one for a tool that edits a file, any
    /// number for a script.
    pub edits: Vec<EditDto>,
}

#[derive(Debug, Serialize)]
pub struct EditDto {
    /// What Undo names: the call's id, or `call#n` for a script's nth edit.
    pub id: String,
    pub path: String,
    pub diff: String,
    pub undone: bool,
}

#[derive(Debug, Serialize)]
pub struct Thread {
    pub conversation_id: String,
    pub title: String,
    pub backend: String,
    pub model_id: String,
    pub messages: Vec<ThreadMessage>,
    /// What each helper agent did, keyed by the `dispatch_agent` call it ran for.
    pub helpers: Vec<HelperLog>,
    /// The team chat, oldest first.
    pub team: Vec<TeamLine>,
}

/// A saved line of the team chat; shaped like the live `team` event.
#[derive(Debug, Serialize)]
pub struct TeamLine {
    pub id: String,
    pub at: chrono::DateTime<chrono::Utc>,
    #[serde(flatten)]
    pub post: ws_context::TeamPost,
}

#[derive(Debug, Serialize)]
pub struct HelperLog {
    pub dispatch: String,
    pub agent: String,
    pub entries: Vec<HelperEntry>,
}

#[derive(Debug, Serialize)]
pub struct ModelOption {
    pub backend: String,
    pub model_id: String,
    pub display_name: String,
    /// True while this model still has only guessed capabilities, so the UI
    /// can warn.
    pub unprofiled: bool,
    /// On its provider's own list, so a pick missing from that list is gone.
    pub listed: bool,
    /// False when it can only chat: its connection carries no tools.
    pub tools: bool,
    /// Whether it can lead a team or work in one. Local models work alone.
    pub team: bool,
}

#[derive(Debug, Serialize)]
pub struct BackendInfo {
    pub id: String,
    /// True for the three first-party adapters, which cannot be deleted.
    pub built_in: bool,
    pub has_key: bool,
    /// False for the local engine, which authenticates to nothing.
    pub needs_key: bool,
}

#[derive(Debug, Serialize)]
pub struct CompatProviderDto {
    pub id: String,
    pub display_name: String,
    pub base_url: String,
    pub enabled: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ProfileDto {
    pub context_window: u32,
    pub max_output_tokens: u32,
    pub vision: bool,
    pub thinking: String,
    pub thinking_budget: Option<u32>,
}

fn role_str(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

fn status_parts(status: &MsgStatus) -> (&'static str, Option<String>) {
    match status {
        MsgStatus::Complete => ("complete", None),
        MsgStatus::Cancelled => ("cancelled", None),
        MsgStatus::Failed { reason } => ("failed", Some(reason.clone())),
    }
}

// ---- conversations ----------------------------------------------------

#[tauri::command]
pub fn list_conversations(state: State<'_, AppState>) -> CmdResult<Vec<ConversationSummary>> {
    let store = state.store.lock().map_err(|_| "store unavailable")?;
    let list = store.list_conversations().map_err(err)?;
    Ok(list
        .into_iter()
        .map(|c| ConversationSummary {
            id: c.id.to_string(),
            title: c.title,
            backend: c.current_model.backend.to_string(),
            model_id: c.current_model.model_id,
        })
        .collect())
}

#[tauri::command]
pub fn create_conversation(
    state: State<'_, AppState>,
    title: String,
    backend: String,
    model_id: String,
) -> CmdResult<String> {
    let model = ModelRef::new(backend, model_id);
    let id = state
        .orchestrator
        .create_conversation(&title, model)
        .map_err(err)?;
    Ok(id.to_string())
}

#[tauri::command]
pub fn rename_conversation(
    state: State<'_, AppState>,
    conversation: String,
    title: String,
) -> CmdResult<()> {
    let id = conv_id(&conversation)?;
    let store = state.store.lock().map_err(|_| "store unavailable")?;
    store.rename_conversation(id, &title).map_err(err)
}

#[tauri::command]
pub fn delete_conversation(state: State<'_, AppState>, conversation: String) -> CmdResult<()> {
    let id = conv_id(&conversation)?;
    let store = state.store.lock().map_err(|_| "store unavailable")?;
    store.delete_conversation(id).map_err(err)
}

#[tauri::command]
pub fn load_thread(state: State<'_, AppState>, conversation: String) -> CmdResult<Thread> {
    let id = conv_id(&conversation)?;
    // Read before locking the store below: this takes the same lock.
    let mut edits: std::collections::HashMap<String, Vec<ws_core::EditView>> =
        std::collections::HashMap::new();
    for e in state.orchestrator.file_edits(id).map_err(err)? {
        let call = e.call_id.split('#').next().unwrap_or_default().to_owned();
        edits.entry(call).or_default().push(e);
    }
    let store = state.store.lock().map_err(|_| "store unavailable")?;

    let conv = store
        .get_conversation(id)
        .map_err(err)?
        .ok_or("conversation not found")?;
    let path = store.load_active_path(id).map_err(err)?;

    let mut messages = Vec::with_capacity(path.len());
    for m in &path {
        // Sibling counts drive the "< 2/3 >" navigator.
        let siblings = store.siblings(m.id).map_err(err)?;
        let index = siblings
            .iter()
            .position(|s| s.id == m.id)
            .map_or(0, |i| u32::try_from(i).unwrap_or(0));
        let (status, failure_reason) = status_parts(&m.status);

        let reasoning = m.parts.iter().find_map(|p| match p {
            Part::Reasoning { visible_text } => visible_text.clone(),
            _ => None,
        });

        let skill = m
            .parts
            .first()
            .and_then(Part::as_text)
            .and_then(ws_core::skills::unwrap_envelope);

        messages.push(ThreadMessage {
            id: m.id.to_string(),
            role: role_str(m.role).to_owned(),
            skill: skill.map(|(name, instructions)| SkillUseDto {
                name: name.to_owned(),
                instructions: instructions.to_owned(),
            }),
            text: if skill.is_some() {
                m.parts.iter().skip(1).filter_map(Part::as_text).collect()
            } else {
                m.text_content()
            },
            reasoning,
            status: status.to_owned(),
            failure_reason,
            model_id: m.author_model.as_ref().map(|a| a.model_id.clone()),
            branch_index: index + 1,
            branch_total: u32::try_from(siblings.len()).unwrap_or(1).max(1),
            tool_calls: m
                .parts
                .iter()
                .filter_map(|p| match p {
                    Part::ToolCall {
                        call_id,
                        name,
                        args_json,
                    } => Some(ToolCallDto {
                        call_id: call_id.clone(),
                        name: name.clone(),
                        args: args_json.clone(),
                    }),
                    _ => None,
                })
                .collect(),
            tool_results: m
                .parts
                .iter()
                .filter_map(|p| match p {
                    Part::ToolResult {
                        call_id,
                        content,
                        is_error,
                    } => Some(ToolResultDto {
                        call_id: call_id.clone(),
                        text: content.iter().filter_map(Part::as_text).collect(),
                        is_error: *is_error,
                        edits: edits
                            .remove(call_id)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|e| EditDto {
                                id: e.call_id,
                                path: e.path,
                                diff: e.diff,
                                undone: e.undone,
                            })
                            .collect(),
                    }),
                    _ => None,
                })
                .collect(),
        });
    }

    let mut helpers = Vec::new();
    let mut team = Vec::new();
    for e in store.list_events(id).map_err(err)? {
        match e.kind {
            EventKind::HelperLog {
                dispatch,
                agent,
                entries,
            } => helpers.push(HelperLog {
                dispatch,
                agent,
                entries,
            }),
            EventKind::Team(post) => team.push(TeamLine {
                id: e.id.to_string(),
                at: e.at,
                post,
            }),
            EventKind::ModelSwitch { .. } => {}
        }
    }

    Ok(Thread {
        conversation_id: id.to_string(),
        title: conv.title,
        backend: conv.current_model.backend.to_string(),
        model_id: conv.current_model.model_id,
        messages,
        helpers,
        team,
    })
}

#[tauri::command]
pub fn siblings_of(state: State<'_, AppState>, message: String) -> CmdResult<Vec<String>> {
    let id = msg_id(&message)?;
    let store = state.store.lock().map_err(|_| "store unavailable")?;
    Ok(store
        .siblings(id)
        .map_err(err)?
        .into_iter()
        .map(|m| m.id.to_string())
        .collect())
}

/// Move the visible thread to a different branch.
#[tauri::command]
pub fn select_branch(
    state: State<'_, AppState>,
    conversation: String,
    message: String,
) -> CmdResult<()> {
    let conv = conv_id(&conversation)?;
    let leaf = msg_id(&message)?;
    let store = state.store.lock().map_err(|_| "store unavailable")?;
    store.set_active_leaf(conv, Some(leaf)).map_err(err)
}

// ---- turns ------------------------------------------------------------

/// Send a user message and stream the reply over `on_event`.
///
/// A channel per turn rather than a global event name, so two conversations
/// streaming at once cannot interleave.
#[tauri::command]
pub async fn send_message(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    conversation: String,
    text: String,
    coordinate: Option<bool>,
    on_event: Channel<TurnEvent>,
) -> CmdResult<()> {
    let conv = conv_id(&conversation)?;
    let parts = if coordinate == Some(true) {
        let plan = state.workspace.folder().and_then(|root| {
            std::fs::read_to_string(std::path::Path::new(&root).join(ws_core::PLAN_FILE)).ok()
        });
        coordinate_parts(&text, plan.as_deref())
    } else {
        // `/name request` runs a skill: its instructions travel with the message.
        state
            .skills
            .current()
            .expand(&text)
            .unwrap_or_else(|| vec![Part::text(text)])
    };
    state
        .orchestrator
        .append_user_message(conv, parts)
        .map_err(err)?;
    stream_turn(&app, &state, conv, on_event).await
}

/// The message that makes the model the coordinator: its instructions (and the
/// plan a previous run left) folded under `/coordinate`, then the task. An
/// empty task carries on with the plan.
fn coordinate_parts(task: &str, plan: Option<&str>) -> Vec<Part> {
    let task = task.trim();
    vec![
        Part::text(ws_core::skills::envelope(
            "coordinate",
            "built-in",
            &ws_core::coordinator_instructions(plan),
        )),
        Part::text(if task.is_empty() {
            "Continue the plan."
        } else {
            task
        }),
    ]
}

/// The models a worker switches to, in order, when its own fails.
#[tauri::command]
pub fn worker_fallbacks(state: State<'_, AppState>) -> Vec<ModelRef> {
    ws_core::load_worker_fallbacks(&state.data_dir)
}

/// Save the fallback list and use it from the next worker on.
#[tauri::command]
pub fn set_worker_fallbacks(state: State<'_, AppState>, models: Vec<ModelRef>) -> CmdResult<()> {
    ws_core::save_worker_fallbacks(&state.data_dir, &models).map_err(err)?;
    state.orchestrator.set_worker_fallbacks(models);
    Ok(())
}

/// The model workers start on; none means the chat's.
#[tauri::command]
pub fn worker_model(state: State<'_, AppState>) -> Option<ModelRef> {
    ws_core::load_worker_model(&state.data_dir)
}

/// Save the worker model and use it from the next worker on.
#[tauri::command]
pub fn set_worker_model(state: State<'_, AppState>, model: Option<ModelRef>) -> CmdResult<()> {
    ws_core::save_worker_model(&state.data_dir, model.as_ref()).map_err(err)?;
    state.orchestrator.set_worker_model(model);
    Ok(())
}

/// A team role, the model it starts on (none: the worker model) and its own
/// fallbacks (empty: the shared list).
#[derive(Debug, Serialize)]
pub struct RoleModel {
    role: &'static str,
    description: &'static str,
    model: Option<ModelRef>,
    fallbacks: Vec<ModelRef>,
}

/// Every team role, with its saved model and fallbacks.
#[tauri::command]
pub fn role_models(state: State<'_, AppState>) -> Vec<RoleModel> {
    let saved = ws_core::load_role_models(&state.data_dir);
    let fallbacks = ws_core::load_role_fallbacks(&state.data_dir);
    ws_core::roles()
        .map(|(role, description)| RoleModel {
            role,
            description,
            model: saved.get(role).cloned(),
            fallbacks: fallbacks.get(role).cloned().unwrap_or_default(),
        })
        .collect()
}

/// Save `role`'s own fallbacks (empty: back to the shared list) and use them
/// from its next task on.
#[tauri::command]
pub fn set_role_fallbacks(
    state: State<'_, AppState>,
    role: String,
    models: Vec<ModelRef>,
) -> CmdResult<()> {
    if !ws_core::roles().any(|(r, _)| r == role) {
        return Err(format!("there is no team role called {role}"));
    }
    let mut saved = ws_core::load_role_fallbacks(&state.data_dir);
    if models.is_empty() {
        saved.remove(&role);
    } else {
        saved.insert(role, models);
    }
    ws_core::save_role_fallbacks(&state.data_dir, &saved).map_err(err)?;
    state.orchestrator.set_role_fallbacks(saved);
    Ok(())
}

/// Save `role`'s model (none: back to the worker model) and use it from its
/// next task on.
#[tauri::command]
pub fn set_role_model(
    state: State<'_, AppState>,
    role: String,
    model: Option<ModelRef>,
) -> CmdResult<()> {
    if !ws_core::roles().any(|(r, _)| r == role) {
        return Err(format!("there is no team role called {role}"));
    }
    let mut saved = ws_core::load_role_models(&state.data_dir);
    match model {
        Some(m) => saved.insert(role, m),
        None => saved.remove(&role),
    };
    ws_core::save_role_models(&state.data_dir, &saved).map_err(err)?;
    state.orchestrator.set_role_models(saved);
    Ok(())
}

/// Regenerate an assistant message as a new sibling.
#[tauri::command]
pub async fn regenerate(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    conversation: String,
    message: String,
    on_event: Channel<TurnEvent>,
) -> CmdResult<()> {
    let conv = conv_id(&conversation)?;
    let msg = msg_id(&message)?;
    state
        .orchestrator
        .prepare_regenerate(conv, msg)
        .map_err(err)?;
    stream_turn(&app, &state, conv, on_event).await
}

async fn stream_turn(
    app: &tauri::AppHandle,
    state: &State<'_, AppState>,
    conv: ConvId,
    on_event: Channel<TurnEvent>,
) -> CmdResult<()> {
    let cancel = state.begin_turn(conv);
    let _awake = crate::awake::hold();
    let orchestrator = state.orchestrator.clone();

    let (tx, mut rx) = tokio::sync::mpsc::channel::<TurnEvent>(256);
    let handle = app.clone();
    let forward = tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            if matches!(
                event,
                TurnEvent::ApprovalRequired { .. } | TurnEvent::Question { .. }
            ) {
                crate::tray::need_you(&handle);
            }
            // A send failure means the window is gone; the turn still finishes
            // and persists, so nothing is lost.
            if on_event.send(event).is_err() {
                break;
            }
        }
    });

    let result = orchestrator.run_turn(conv, tx, cancel).await;
    let _ = forward.await;
    state.end_turn(conv);
    crate::tray::quit_if_done(app);

    result.map(|_| ()).map_err(err)
}

/// Closing the window: hide it to the tray instead if agents are working.
/// Returns whether it did, so the window knows not to close.
#[tauri::command]
pub fn hide_if_working(app: tauri::AppHandle) -> bool {
    crate::tray::hide_if_working(&app)
}

/// Stop the turn streaming in this conversation. Partial text is kept.
#[tauri::command]
pub fn cancel_turn(state: State<'_, AppState>, conversation: String) -> CmdResult<()> {
    let conv = conv_id(&conversation)?;
    state.cancel(conv);
    Ok(())
}

#[tauri::command]
pub fn switch_model(
    state: State<'_, AppState>,
    conversation: String,
    backend: String,
    model_id: String,
) -> CmdResult<()> {
    let conv = conv_id(&conversation)?;
    state
        .orchestrator
        .switch_model(conv, ModelRef::new(backend, model_id))
        .map_err(err)
}

#[tauri::command]
pub fn get_context_view(
    state: State<'_, AppState>,
    message: String,
) -> CmdResult<Option<ContextView>> {
    let id = msg_id(&message)?;
    let store = state.store.lock().map_err(|_| "store unavailable")?;
    store.get_context_view(id).map_err(err)
}

// ---- models and profiles ----------------------------------------------

/// The models each provider offers now. One that gave no list this time (down,
/// offline) keeps its last one from `last`; one whose key is gone does not.
fn current_lists(
    last: &mut HashMap<BackendId, Vec<ModelInfo>>,
    fresh: Vec<(BackendId, Result<Vec<ModelInfo>, ws_context::BackendError>)>,
) -> Vec<ModelInfo> {
    let mut out = Vec::new();
    for (backend, result) in fresh {
        match result {
            Ok(models) if !models.is_empty() => {
                last.insert(backend.clone(), models);
            }
            Err(ws_context::BackendError::MissingApiKey { .. }) => {
                last.remove(&backend);
            }
            // The local engine's empty list is the truth: nothing is loaded.
            Ok(_) if backend.as_str() == crate::state::LOCAL => {
                last.remove(&backend);
            }
            Ok(_) => tracing::debug!(%backend, "no models from this backend"),
            Err(e) => tracing::debug!(%backend, error = %e, "no model list from this backend"),
        }
        out.extend(last.get(&backend).into_iter().flatten().cloned());
    }
    out
}

/// What the picker shows: what the providers offer, and the profiled models of
/// any that gave no list, so an offline user still sees their own setup. A
/// profiled model its provider no longer lists is left out: it can only fail.
fn model_options(
    listed: Vec<ModelInfo>,
    profiled: Vec<(ModelRef, bool)>,
    unprofiled: impl Fn(&ModelRef) -> bool,
    tools: impl Fn(&ModelRef) -> bool,
    team: impl Fn(&ModelRef) -> bool,
) -> Vec<ModelOption> {
    let local = |m: &ModelRef| m.backend.as_str() == crate::state::LOCAL;
    let answered: HashSet<BackendId> = listed.iter().map(|i| i.model.backend.clone()).collect();
    let mut seen = HashSet::new();
    let mut options: Vec<ModelOption> = Vec::new();
    for info in listed {
        if seen.insert(info.model.clone()) {
            options.push(ModelOption {
                backend: info.model.backend.to_string(),
                display_name: info.display_name,
                // "Unprofiled" means the numbers are conservative guesses the
                // user should correct. The local engine's are measured from
                // the file, so the warning would be false there.
                unprofiled: !local(&info.model) && unprofiled(&info.model),
                listed: !local(&info.model),
                tools: tools(&info.model),
                team: team(&info.model),
                model_id: info.model.model_id,
            });
        }
    }
    for (model, user_edited) in profiled {
        if (local(&model) || !answered.contains(&model.backend)) && seen.insert(model.clone()) {
            options.push(ModelOption {
                tools: tools(&model),
                team: team(&model),
                backend: model.backend.to_string(),
                display_name: model.model_id.clone(),
                model_id: model.model_id,
                unprofiled: !user_edited,
                listed: false,
            });
        }
    }
    // By name: what the picker shows, so a model can be found by typing it.
    options.sort_by_cached_key(|o| (o.backend.clone(), o.display_name.to_lowercase()));
    options
}

/// Model ids come from the providers, merged with anything already profiled.
/// Never a hardcoded list.
///
/// One provider being unreachable or unconfigured must not empty the picker,
/// so failures are logged per backend and the rest still render.
#[tauri::command]
pub async fn list_models(state: State<'_, AppState>) -> CmdResult<Vec<ModelOption>> {
    let profiles = state.profiles.clone();
    // Not from a provider with no key: those can only fail.
    let secrets = SecretStore::new();
    let usable = |backend: &BackendId| {
        backend.as_str() == crate::state::LOCAL
            || secrets.has_key(backend.as_str()).unwrap_or(false)
    };
    let profiled = state
        .store
        .lock()
        .ok()
        .and_then(|s| s.list_model_profiles().ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|r| usable(&r.model.backend))
        .map(|r| (r.model, r.user_edited))
        .collect();

    let fresh = state.orchestrator.list_all_models().await;
    let listed = {
        let mut last = state
            .model_lists
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        current_lists(&mut last, fresh)
    };
    for info in &listed {
        // A provider that reports its own limits pre-fills the profile, so the
        // user is not asked to guess (Gemini does).
        if let Some(caps) = &info.known_capabilities {
            if profiles.is_unprofiled(&info.model) {
                profiles.set(
                    info.model.clone(),
                    Profile {
                        capabilities: caps.clone(),
                        thinking: ThinkingMode::Off,
                        // Still not user-edited: reported limits are better
                        // than defaults, not confirmed.
                        user_edited: false,
                    },
                );
            }
        }
    }
    Ok(model_options(
        listed,
        profiled,
        |m| profiles.is_unprofiled(m),
        |m| state.orchestrator.tools_enabled(m),
        |m| state.orchestrator.teams_enabled(m),
    ))
}

/// The backends the app knows about, for grouping the picker and for the
/// settings panel to show which have keys.
#[tauri::command]
pub fn list_backends(state: State<'_, AppState>) -> CmdResult<Vec<BackendInfo>> {
    let secrets = SecretStore::new();
    let mut out = Vec::new();

    for id in state.orchestrator.backend_ids() {
        let built_in = crate::state::BUILT_IN.contains(&id.as_str());
        // The local engine has no account and no endpoint, so offering it a
        // key field would just be a box that can never be right.
        let needs_key = id.as_str() != crate::state::LOCAL;
        out.push(BackendInfo {
            has_key: needs_key && secrets.has_key(id.as_str()).unwrap_or(false),
            id: id.to_string(),
            built_in,
            needs_key,
        });
    }
    Ok(out)
}

/// Add or update an OpenAI-compatible endpoint.
///
/// Takes effect on the next launch: backends are wired up at startup.
#[tauri::command]
pub fn save_compat_provider(
    state: State<'_, AppState>,
    id: String,
    display_name: String,
    base_url: String,
    extra_headers: std::collections::BTreeMap<String, String>,
) -> CmdResult<()> {
    let id = id.trim();
    if id.is_empty() || base_url.trim().is_empty() {
        return Err("an endpoint needs an id and a base URL".to_owned());
    }
    check_endpoint_id(id)?;
    check_endpoint(&base_url, &extra_headers)?;

    let store = state.store.lock().map_err(|_| "store unavailable")?;
    store
        .save_provider(&ws_store::StoredProvider {
            id: ws_context::BackendId::new(id),
            kind: "openai_compat".to_owned(),
            display_name,
            base_url: Some(base_url),
            extra_headers,
            enabled: true,
        })
        .map_err(err)
}

/// An endpoint's key is saved and sent under its id, and its models are listed
/// under it, so it cannot be one Workspace uses for something else.
fn check_endpoint_id(id: &str) -> Result<(), String> {
    if crate::state::has_own_secret(id) || id.eq_ignore_ascii_case(crate::state::LOCAL) {
        return Err(format!(
            "Workspace uses the id {id} itself; choose another, like my-{id}"
        ));
    }
    Ok(())
}

/// An endpoint receives the API key on every request, so it must be reachable
/// over https (plain http only for this machine), and the key belongs in the
/// credential store, not in headers kept as plain text in the database.
fn check_endpoint(
    base_url: &str,
    headers: &std::collections::BTreeMap<String, String>,
) -> Result<(), String> {
    let url = reqwest::Url::parse(base_url.trim()).map_err(|e| format!("not a valid URL: {e}"))?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if url.scheme() != "https" && !(url.scheme() == "http" && local) {
        return Err("use an https:// URL; plain http is only allowed for localhost".to_owned());
    }
    let secret = |h: &str| {
        let h = h.to_ascii_lowercase();
        h == "authorization" || h.contains("api-key") || h.contains("apikey") || h.contains("token")
    };
    if let Some(name) = headers.keys().find(|h| secret(h)) {
        return Err(format!(
            "{name} looks like a credential; set the API key for this endpoint instead, so it is kept in the credential store"
        ));
    }
    Ok(())
}

#[tauri::command]
pub fn list_compat_providers(state: State<'_, AppState>) -> CmdResult<Vec<CompatProviderDto>> {
    let store = state.store.lock().map_err(|_| "store unavailable")?;
    Ok(store
        .list_providers()
        .map_err(err)?
        .into_iter()
        .map(|p| CompatProviderDto {
            id: p.id.to_string(),
            display_name: p.display_name,
            base_url: p.base_url.unwrap_or_default(),
            enabled: p.enabled,
        })
        .collect())
}

#[tauri::command]
pub fn delete_compat_provider(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    let store = state.store.lock().map_err(|_| "store unavailable")?;
    store
        .delete_provider(&ws_context::BackendId::new(id))
        .map_err(err)
}

#[tauri::command]
pub fn get_model_profile(
    state: State<'_, AppState>,
    backend: String,
    model_id: String,
) -> CmdResult<ProfileDto> {
    let model = ModelRef::new(backend, model_id);
    let p = state.profiles.get(&model);
    let (thinking, budget) = match p.thinking {
        ThinkingMode::Off => ("off", None),
        ThinkingMode::Adaptive => ("adaptive", None),
        ThinkingMode::Enabled { budget_tokens } => ("enabled", Some(budget_tokens)),
    };
    Ok(ProfileDto {
        context_window: p.capabilities.context_window,
        max_output_tokens: p.capabilities.max_output_tokens,
        vision: p.capabilities.vision,
        thinking: thinking.to_owned(),
        thinking_budget: budget,
    })
}

#[tauri::command]
pub fn set_model_profile(
    state: State<'_, AppState>,
    backend: String,
    model_id: String,
    profile: ProfileDto,
) -> CmdResult<()> {
    let model = ModelRef::new(backend, model_id);
    let thinking = match profile.thinking.as_str() {
        "adaptive" => ThinkingMode::Adaptive,
        "enabled" => ThinkingMode::Enabled {
            budget_tokens: profile.thinking_budget.unwrap_or(4096),
        },
        _ => ThinkingMode::Off,
    };
    let capabilities = ModelCapabilities {
        context_window: profile.context_window,
        max_output_tokens: profile.max_output_tokens,
        vision: profile.vision,
        ..ModelCapabilities::default()
    };

    let caps_json = serde_json::to_string(&capabilities).map_err(err)?;
    let thinking_json = serde_json::to_string(&thinking).map_err(err)?;
    {
        let store = state.store.lock().map_err(|_| "store unavailable")?;
        store
            .save_model_profile(&model, &caps_json, Some(&thinking_json), true)
            .map_err(err)?;
    }
    state.profiles.set(
        model,
        Profile {
            capabilities,
            thinking,
            user_edited: true,
        },
    );
    Ok(())
}

// ---- secrets ----------------------------------------------------------
//
// The UI can set, replace, delete and check for a key, but
// there is deliberately no command to read one back.

/// The chats' encryption key sits beside the API keys: the UI may not touch it.
fn api_account(backend: &str) -> CmdResult<&str> {
    if backend.eq_ignore_ascii_case(ws_store::encryption::KEY_ACCOUNT) {
        return Err(err("that name is reserved for the chats' encryption key"));
    }
    Ok(backend)
}

#[tauri::command]
pub fn set_api_key(backend: String, key: String) -> CmdResult<()> {
    SecretStore::new()
        .set_key(api_account(&backend)?, &Secret::new(key))
        .map_err(err)
}

#[tauri::command]
pub fn has_api_key(backend: String) -> CmdResult<bool> {
    SecretStore::new()
        .has_key(api_account(&backend)?)
        .map_err(err)
}

#[tauri::command]
pub fn delete_api_key(backend: String) -> CmdResult<()> {
    SecretStore::new()
        .delete_key(api_account(&backend)?)
        .map_err(err)
}

#[derive(Debug, Serialize)]
pub struct ChatEncryption {
    /// What the user chose; takes effect at the next start.
    pub wanted: bool,
    /// Whether the chats are encrypted now.
    pub on: bool,
}

#[tauri::command]
pub fn chat_encryption(state: State<'_, AppState>) -> CmdResult<ChatEncryption> {
    let state_now = ws_store::encryption::file_state(&state.data_dir.join("ws.db")).map_err(err)?;
    Ok(ChatEncryption {
        wanted: ws_store::encryption::wanted(&state.data_dir),
        on: state_now == ws_store::encryption::FileState::Encrypted,
    })
}

#[tauri::command]
pub fn set_chat_encryption(state: State<'_, AppState>, encrypt: bool) -> CmdResult<()> {
    ws_store::encryption::set_wanted(&state.data_dir, encrypt).map_err(err)
}

// ---- the local engine -------------------------

/// What a GGUF says about itself, before anything is loaded.
#[derive(Debug, Serialize)]
pub struct LocalModelInfo {
    pub path: String,
    pub file_name: String,
    pub architecture: String,
    pub supported: bool,
    /// Why not, when `supported` is false.
    pub unsupported_reason: Option<String>,
    pub quant_summary: String,
    pub context_length: Option<u32>,
    pub has_chat_template: bool,
    /// Set when the file needs RoPE scaling this build does not apply.
    pub ignored_rope_scaling: Option<String>,
    pub file_size_bytes: u64,
    /// The context a load would choose now, its estimated memory, and whether
    /// that fits.
    pub default_context_cap: u32,
    pub estimated_bytes: u64,
    pub available_bytes: u64,
    pub fits: bool,
}

/// What is loaded right now.
#[derive(Debug, Serialize)]
pub struct LoadedModelDto {
    pub path: String,
    pub file_name: String,
    pub context_cap: u32,
    pub model_context_length: Option<u32>,
    pub vocab_size: usize,
    pub quant_summary: String,
    pub threads: usize,
    pub weights_bytes: u64,
    pub kv_cache_bytes: u64,
    /// Whether it can work on files, not only chat.
    pub tools: bool,
    /// The largest context cap this build can address.
    pub max_context_cap: u32,
    /// Set when the loaded file needs RoPE scaling this build does not apply.
    pub ignored_rope_scaling: Option<String>,
}

fn to_dto(info: &ws_engine::LoadedInfo) -> LoadedModelDto {
    LoadedModelDto {
        path: info.path.display().to_string(),
        file_name: file_name_of(&info.path),
        context_cap: info.context_cap,
        model_context_length: info.model_context_length,
        vocab_size: info.vocab_size,
        quant_summary: info.quant_summary.clone(),
        threads: info.threads,
        weights_bytes: info.memory.weights_bytes,
        kv_cache_bytes: info.memory.kv_cache_bytes,
        tools: info.calls.is_some(),
        max_context_cap: ws_engine::MAX_CONTEXT_CAP,
        ignored_rope_scaling: info.ignored_rope_scaling.clone(),
    }
}

fn file_name_of(path: &std::path::Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// Read a GGUF header without loading it.
///
/// Separate from `load_local_model` on purpose: the user should be able to see
/// what a file is, and whether it will fit, before committing to a load that
/// takes seconds and gigabytes.
#[tauri::command]
pub async fn inspect_local_model(
    state: State<'_, AppState>,
    path: String,
) -> CmdResult<LocalModelInfo> {
    let path = std::path::PathBuf::from(path);
    let info = state.local.engine().inspect(path).await.map_err(err)?;

    let supported = ws_engine::gguf::require_supported(&info);
    let default_context_cap = ws_engine::memory::default_cap(&info);
    let estimate = ws_engine::memory::estimate(&info, default_context_cap);
    let available = ws_engine::memory::available_memory();

    Ok(LocalModelInfo {
        file_name: file_name_of(&info.path),
        path: info.path.display().to_string(),
        architecture: info.architecture.clone(),
        supported: supported.is_ok(),
        unsupported_reason: supported.err().map(|e| e.to_string()),
        quant_summary: info.quant_summary.clone(),
        context_length: info.context_length,
        has_chat_template: info.has_chat_template,
        ignored_rope_scaling: info.ignored_rope_scaling(),
        file_size_bytes: info.file_size,
        default_context_cap,
        estimated_bytes: estimate.total_bytes,
        available_bytes: available,
        fits: estimate.total_bytes <= available,
    })
}

/// Load a GGUF. Replaces whatever was loaded before.
#[tauri::command]
pub async fn load_local_model(
    state: State<'_, AppState>,
    path: String,
    context_cap: Option<u32>,
) -> CmdResult<LoadedModelDto> {
    let opts = ws_engine::LoadOptions {
        context_cap,
        ..ws_engine::LoadOptions::default()
    };
    let info = state
        .local
        .load(std::path::PathBuf::from(path), opts)
        .await
        .map_err(err)?;

    // The engine knows its own window exactly, so record it as a profile
    // rather than leaving the model "unprofiled" with conservative defaults.
    let model = ModelRef::new(crate::state::LOCAL, file_name_of(&info.path));
    state.profiles.set(
        model,
        Profile {
            capabilities: ModelCapabilities {
                context_window: info.context_cap,
                token_counting: ws_context::TokenCounting::Exact,
                ..ModelCapabilities::for_window(info.context_cap)
            },
            thinking: ThinkingMode::Off,
            user_edited: false,
        },
    );

    Ok(to_dto(&info))
}

#[tauri::command]
pub async fn unload_local_model(state: State<'_, AppState>) -> CmdResult<()> {
    state.local.unload().await.map_err(err)
}

#[tauri::command]
pub async fn local_model_status(state: State<'_, AppState>) -> CmdResult<Option<LoadedModelDto>> {
    Ok(state.local.loaded_info().as_ref().map(to_dto))
}

// ---- tools (MCP) ------------------------------------------------------

/// Answer a tool call waiting for approval. False if it is no longer waiting.
#[tauri::command]
pub fn resolve_approval(state: State<'_, AppState>, call_id: String, approved: bool) -> bool {
    state.orchestrator.resolve_approval(&call_id, approved)
}

/// Answer the lead's question. False if it is no longer asking.
#[tauri::command]
pub fn answer_question(state: State<'_, AppState>, call_id: String, answer: String) -> bool {
    state.orchestrator.answer_question(&call_id, answer)
}

/// Chats whose team run was cut off when Workspace closed, for the window
/// to offer Resume or End.
#[tauri::command]
pub fn interrupted_team_runs(state: State<'_, AppState>) -> Vec<String> {
    state
        .orchestrator
        .interrupted_team_runs()
        .iter()
        .map(ToString::to_string)
        .collect()
}

/// End a run Workspace closed on without resuming it: the team's work so
/// far is saved on its branch, as a finished run's is.
#[tauri::command]
pub fn end_team_run(state: State<'_, AppState>, conversation: String) -> CmdResult<()> {
    let conv = conv_id(&conversation)?;
    state.orchestrator.end_team_run(conv).map_err(err)
}

/// One entry on a team's shared board.
#[derive(Debug, Serialize)]
pub struct BoardEntryDto {
    pub key: String,
    pub value: String,
    pub version: i64,
    pub author: String,
}

/// What a chat has used and cost, by worker, task and model.
#[tauri::command]
pub fn chat_usage(
    state: State<'_, AppState>,
    conversation: String,
) -> CmdResult<Vec<ws_store::UsageLine>> {
    let id = conv_id(&conversation)?;
    let store = state.store.lock().map_err(|_| "store unavailable")?;
    store.chat_usage(id).map_err(err)
}

/// What everything has used and cost since `since` (unix seconds), by chat and model.
#[tauri::command]
pub fn usage_since(state: State<'_, AppState>, since: i64) -> CmdResult<Vec<ws_store::UsageLine>> {
    let store = state.store.lock().map_err(|_| "store unavailable")?;
    store.usage_since(since).map_err(err)
}

/// The shared board of the chat's latest team run, by key.
#[tauri::command]
pub fn team_board(
    state: State<'_, AppState>,
    conversation: String,
) -> CmdResult<Vec<BoardEntryDto>> {
    let id = conv_id(&conversation)?;
    let store = state.store.lock().map_err(|_| "store unavailable")?;
    Ok(store
        .team_board(id)
        .map_err(err)?
        .into_iter()
        .map(|e| BoardEntryDto {
            key: e.key,
            value: e.value,
            version: e.version,
            author: e.author,
        })
        .collect())
}

/// Tell the team working in a chat something, mid-run. Returns the team
/// chat line, saved, so the window shows it at once.
#[tauri::command]
pub fn team_note(
    state: State<'_, AppState>,
    conversation: String,
    text: String,
) -> CmdResult<TeamLine> {
    let conv = conv_id(&conversation)?;
    if text.trim().is_empty() {
        return Err("write something to tell the team".to_owned());
    }
    let (id, at) = state.orchestrator.user_note(conv, &text).map_err(err)?;
    Ok(TeamLine {
        id,
        at,
        post: ws_context::TeamPost {
            what: ws_context::TeamWhat::Note,
            from: "you".to_owned(),
            dispatch: String::new(),
            to: None,
            text: text.trim().to_owned(),
        },
    })
}

/// Which routine calls run without asking.
#[tauri::command]
pub fn approval_rules(state: State<'_, AppState>) -> ws_core::rules::ApprovalRules {
    ws_core::rules::load_rules(&state.data_dir)
}

/// Save the rules and use them from the next call on.
#[tauri::command]
pub fn set_approval_rules(
    state: State<'_, AppState>,
    rules: ws_core::rules::ApprovalRules,
) -> CmdResult<()> {
    ws_core::rules::save_rules(&state.data_dir, &rules).map_err(err)?;
    state.orchestrator.set_rules(rules);
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct McpStatusDto {
    /// Where to put the `mcpServers` config.
    pub config_path: String,
    pub servers: Vec<ws_mcp::ServerStatus>,
}

#[tauri::command]
pub fn mcp_status(state: State<'_, AppState>) -> McpStatusDto {
    McpStatusDto {
        config_path: state.mcp.config_path.display().to_string(),
        servers: state.mcp.status(),
    }
}

// Skills: listed, added and removed in addons.rs.

// ---- knowledge graph (Understand-Anything) ----------------------------------

/// Open the knowledge-graph dashboard for a project folder. Returns its URL.
#[tauri::command]
pub async fn open_graph(app: tauri::AppHandle, project: String) -> CmdResult<String> {
    crate::graph::open(&app, &project).await
}

#[tauri::command]
pub fn has_graph(project: String) -> bool {
    crate::graph::exists(&project)
}

/// Build Workspace's free, model-free graph of a project. `replace` overwrites a
/// graph built some other way (an error starting `EXISTS:` asks for it).
#[tauri::command]
pub async fn build_graph(project: String, replace: bool) -> CmdResult<crate::graph_builder::Built> {
    tauri::async_runtime::spawn_blocking(move || crate::graph_builder::write(&project, replace))
        .await
        .map_err(err)?
}

// ---- project files ---------------------------------------------------------

#[tauri::command]
pub fn list_dir(root: String, path: String) -> CmdResult<Vec<crate::files::Entry>> {
    crate::files::list_dir(&root, &path)
}

/// One question to a model outside any chat; nothing is stored. The blueprint
/// parts builder uses it to turn a description into a part.
#[tauri::command]
pub async fn ask_model(
    state: State<'_, AppState>,
    backend: String,
    model_id: String,
    system: String,
    prompt: String,
    max_tokens: Option<u32>,
) -> CmdResult<String> {
    let model = ModelRef::new(backend, model_id);
    state
        .orchestrator
        .complete(
            &model,
            system,
            prompt,
            // Enough for one part; a whole drawing asks for more.
            max_tokens.unwrap_or(2048).min(16_384),
            &tokio_util::sync::CancellationToken::new(),
        )
        .await
}

#[derive(Debug, Serialize)]
pub struct SearchResult {
    /// Files whose name, or a folder they sit in, matches.
    files: Vec<String>,
    matches: Vec<ws_tools::workspace::Match>,
    /// The search stopped at its limit; a narrower query would show more.
    truncated: bool,
}

/// Files named like `query`, and lines containing it, for the search panel.
#[tauri::command]
pub async fn search_project(root: String, query: String) -> CmdResult<SearchResult> {
    tauri::async_runtime::spawn_blocking(move || {
        let files = ws_tools::workspace::name_matches(&root, &query);
        ws_tools::workspace::search_matches(&root, "", query.trim()).map(|(matches, truncated)| {
            SearchResult {
                files,
                matches,
                truncated,
            }
        })
    })
    .await
    .map_err(err)?
}

/// Every file in the folder, relative and with `/`, for the finder.
#[tauri::command]
pub async fn project_files(root: String) -> CmdResult<Vec<String>> {
    tauri::async_runtime::spawn_blocking(move || {
        let base = std::path::Path::new(&root);
        ws_tools::index::project_files(base)
            .iter()
            .map(|p| {
                p.strip_prefix(base)
                    .unwrap_or(p)
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect()
    })
    .await
    .map_err(err)
}

/// Every definition in the folder, for the finder's symbol search.
#[tauri::command]
pub async fn project_symbols(
    state: State<'_, AppState>,
    root: String,
) -> CmdResult<Vec<ws_tools::index::Def>> {
    let workspace = state.workspace.clone();
    tauri::async_runtime::spawn_blocking(move || workspace.symbols(std::path::Path::new(&root)))
        .await
        .map_err(err)
}

/// The app data folder, where keymap.json lives.
#[tauri::command]
pub fn app_data_folder(state: State<'_, AppState>) -> String {
    state.data_dir.display().to_string()
}

/// Run a git step off the main thread.
async fn git_task<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> CmdResult<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(err)?
}

/// Which lines of the editor's text differ from the staged copy, for the gutter.
#[tauri::command]
pub async fn git_hunks(
    root: String,
    path: String,
    text: String,
) -> CmdResult<Vec<ws_tools::git::Hunk>> {
    git_task(move || ws_tools::git::hunks(&root, &path, &text)).await
}

/// Stage one change of the editor's text.
#[tauri::command]
pub async fn git_stage_hunk(
    root: String,
    path: String,
    text: String,
    index: usize,
) -> CmdResult<()> {
    git_task(move || ws_tools::git::stage_hunk(&root, &path, &text, index)).await
}

#[tauri::command]
pub async fn git_stage(root: String, path: String) -> CmdResult<()> {
    git_task(move || ws_tools::git::stage(&root, &path)).await
}

#[tauri::command]
pub async fn git_unstage(root: String, path: String) -> CmdResult<()> {
    git_task(move || ws_tools::git::unstage(&root, &path)).await
}

/// Commit what is staged; returns the new commit's short id.
#[tauri::command]
pub async fn git_commit(root: String, message: String) -> CmdResult<String> {
    git_task(move || ws_tools::git::commit(&root, &message)).await
}

/// Only a helper's own branch and a commit id, so these commands cannot be
/// pointed at the user's branches.
fn helper_work(branch: &str, base: &str) -> CmdResult<()> {
    let ok = branch.starts_with("ws/")
        && !branch.contains("..")
        && base.len() >= 7
        && base.chars().all(|c| c.is_ascii_hexdigit());
    if ok {
        Ok(())
    } else {
        Err(err("not a helper's branch"))
    }
}

/// What a helper changed in its own copy, or null once merged or discarded.
#[tauri::command]
pub async fn worker_changes(
    root: String,
    branch: String,
    base: String,
) -> CmdResult<Option<Vec<ws_tools::worktree::Changed>>> {
    helper_work(&branch, &base)?;
    git_task(move || ws_tools::worktree::changes(&root, &base, &branch)).await
}

#[tauri::command]
pub async fn worker_diff(root: String, branch: String, base: String) -> CmdResult<String> {
    helper_work(&branch, &base)?;
    git_task(move || ws_tools::worktree::diff(&root, &base, &branch)).await
}

/// Put a helper's changes into the project's files, uncommitted.
#[tauri::command]
pub async fn worker_merge(root: String, branch: String, base: String) -> CmdResult<String> {
    helper_work(&branch, &base)?;
    git_task(move || ws_tools::worktree::merge(&root, &base, &branch)).await
}

#[tauri::command]
pub async fn worker_discard(root: String, branch: String, base: String) -> CmdResult<()> {
    helper_work(&branch, &base)?;
    git_task(move || ws_tools::worktree::discard(&root, &branch)).await
}

#[tauri::command]
pub async fn git_blame(root: String, path: String) -> CmdResult<Vec<ws_tools::git::BlameLine>> {
    git_task(move || ws_tools::git::blame(&root, &path)).await
}

/// What differs from the last commit, for the changes panel.
#[tauri::command]
pub async fn git_status(root: String) -> CmdResult<Vec<ws_tools::git::Change>> {
    tauri::async_runtime::spawn_blocking(move || ws_tools::git::status(&root))
        .await
        .map_err(err)?
}

#[tauri::command]
pub async fn git_diff(root: String, path: String) -> CmdResult<String> {
    tauri::async_runtime::spawn_blocking(move || ws_tools::git::diff(&root, &path))
        .await
        .map_err(err)?
}

#[tauri::command]
pub fn read_text_file(root: String, path: String) -> CmdResult<String> {
    crate::files::read_text(&root, &path)
}

#[tauri::command]
pub fn write_text_file(root: String, path: String, text: String) -> CmdResult<()> {
    crate::files::write_text(&root, &path, &text)
}

#[tauri::command]
pub fn rename_path(root: String, path: String, name: String) -> CmdResult<String> {
    crate::files::rename(&root, &path, &name)
}

/// To the Recycle Bin, not gone.
#[tauri::command]
pub fn delete_path(root: String, path: String) -> CmdResult<()> {
    crate::files::delete(&root, &path)
}

/// A new shell in the terminal panel, in `root`. Returns its id.
#[tauri::command]
pub fn terminal_open(
    state: State<'_, AppState>,
    root: String,
    on_event: Channel<crate::run::RunEvent>,
) -> CmdResult<u64> {
    let root = std::path::Path::new(root.trim())
        .canonicalize()
        .map_err(err)?;
    state.terminals.open(&root, on_event)
}

/// Keystrokes for one shell in the terminal panel.
#[tauri::command]
pub fn terminal_input(state: State<'_, AppState>, id: u64, data: String) {
    state.terminals.input(id, &data);
}

#[tauri::command]
pub fn terminal_resize(state: State<'_, AppState>, id: u64, cols: u16, rows: u16) {
    state.terminals.resize(id, cols, rows);
}

/// Stop a shell whose tab was closed.
#[tauri::command]
pub fn terminal_close(state: State<'_, AppState>, id: u64) {
    state.terminals.close(id);
}

/// `pip install` one package for the Python that runs `.py` files.
#[tauri::command]
pub fn pip_install(
    state: State<'_, AppState>,
    root: String,
    package: String,
    on_event: Channel<crate::run::RunEvent>,
) -> CmdResult<()> {
    let root = std::path::Path::new(root.trim())
        .canonicalize()
        .map_err(err)?;
    state
        .runner
        .start(crate::run::pip_install(&root, &package)?, on_event)
}

#[tauri::command]
pub fn create_dir(root: String, path: String) -> CmdResult<()> {
    crate::files::create_dir(&root, &path)
}

#[tauri::command]
pub fn create_file(root: String, path: String) -> CmdResult<()> {
    crate::files::create_file(&root, &path)
}

/// What the agent's tools act on: the open folder and the file in view.
#[tauri::command]
pub fn set_workspace(state: State<'_, AppState>, root: Option<String>, file: Option<String>) {
    state.workspace.set(root, file);
}

/// The folder the agent's tools act on: the open one, or one the agent was
/// given with `choose_location` when none was open.
#[tauri::command]
pub fn workspace_folder(state: State<'_, AppState>) -> Option<String> {
    state.workspace.folder()
}

// ---- running code -------------------------------------------------------------

/// Compile and run one file in the output panel, stopping any earlier run.
#[tauri::command]
pub fn run_file(
    state: State<'_, AppState>,
    root: String,
    path: String,
    on_event: Channel<crate::run::RunEvent>,
) -> CmdResult<()> {
    let file = crate::files::resolve(&root, &path)?;
    let root = std::path::Path::new(root.trim())
        .canonicalize()
        .map_err(err)?;
    let plan = crate::run::plan(&root, &file)?;
    state.runner.start(plan, on_event)
}

#[tauri::command]
pub fn run_input(state: State<'_, AppState>, data: String) {
    state.runner.input(&data);
}

#[tauri::command]
pub fn run_resize(state: State<'_, AppState>, cols: u16, rows: u16) {
    state.runner.resize(cols, rows);
}

#[tauri::command]
pub fn stop_run(state: State<'_, AppState>) {
    state.runner.stop();
}

/// Put a file back as it was before an agent's edit.
#[tauri::command]
pub fn undo_edit(state: State<'_, AppState>, call_id: String) -> CmdResult<()> {
    state.orchestrator.undo_edit(&call_id).map_err(err)
}

#[cfg(test)]
mod tests {
    // Tests may unwrap and expect: a panic is the failure report.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::{
        api_account, check_endpoint, check_endpoint_id, coordinate_parts, current_lists,
        model_options,
    };
    use std::collections::{BTreeMap, HashMap};
    use ws_context::{BackendId, ModelInfo, ModelRef, Part};

    #[test]
    fn a_coordinated_message_folds_the_instructions_and_plan_under_coordinate() {
        let parts = coordinate_parts("  ", Some("- [x] parser\n- [ ] cli"));
        let (name, body) = parts[0]
            .as_text()
            .and_then(ws_core::skills::unwrap_envelope)
            .unwrap();
        assert_eq!(name, "coordinate");
        assert!(body.contains(ws_core::PLAN_FILE) && body.contains("- [ ] cli"));
        assert_eq!(parts[1].as_text(), Some("Continue the plan."));
        assert_eq!(
            coordinate_parts("add tests", None)[1],
            Part::text("add tests")
        );
    }

    fn offered(backend: &str, ids: &[&str]) -> (BackendId, Vec<ModelInfo>) {
        let backend = BackendId::new(backend);
        let models = ids
            .iter()
            .map(|id| ModelInfo {
                model: ModelRef::new(backend.clone(), *id),
                display_name: format!("Name of {id}"),
                known_capabilities: None,
            })
            .collect();
        (backend, models)
    }

    #[test]
    fn a_provider_that_gives_no_list_keeps_its_last_until_its_key_is_gone() {
        let mut last = HashMap::new();
        let (id, models) = offered("openrouter", &["a", "b"]);
        let ids = |l: Vec<ModelInfo>| -> Vec<String> {
            l.into_iter().map(|m| m.model.model_id).collect()
        };
        let mut ask = |result| ids(current_lists(&mut last, vec![(id.clone(), result)]));
        assert_eq!(ask(Ok(models)), ["a", "b"]);
        assert_eq!(ask(Ok(Vec::new())), ["a", "b"], "it answered with an error");
        let down = ws_context::BackendError::Transport {
            backend: id.clone(),
            message: "offline".to_owned(),
        };
        assert_eq!(ask(Err(down)), ["a", "b"]);
        assert_eq!(ask(Ok(offered("openrouter", &["c"]).1)), ["c"], "replaced");
        let no_key = ws_context::BackendError::MissingApiKey {
            backend: id.clone(),
        };
        assert!(ask(Err(no_key)).is_empty());
    }

    #[test]
    fn a_profiled_model_its_provider_dropped_is_not_offered() {
        let profiled = vec![
            (ModelRef::new("openrouter", "a"), true),
            (ModelRef::new("openrouter", "a:batch"), true),
            (ModelRef::new("offline", "mine"), true),
        ];
        let listed = offered("openrouter", &["a"]).1;
        let tools = |m: &ModelRef| m.backend.as_str() == "openrouter";
        let shown: Vec<_> = model_options(listed, profiled, |_| false, tools, |_| false)
            .into_iter()
            .map(|o| (o.display_name, o.listed, o.tools))
            .collect();
        assert_eq!(
            shown,
            [
                ("mine".to_owned(), false, false),
                ("Name of a".to_owned(), true, true)
            ]
        );
    }

    fn headers(names: &[&str]) -> BTreeMap<String, String> {
        names
            .iter()
            .map(|n| ((*n).to_owned(), "v".to_owned()))
            .collect()
    }

    #[test]
    fn an_endpoint_cannot_take_a_name_workspace_keeps_something_under() {
        // Its key is saved and sent under its name: as "github" it would be
        // sent the GitHub token. Windows' store takes either case.
        for taken in [
            "openai",
            "OpenAI",
            "github",
            "GitHub",
            "chat-encryption-key",
            "Chat-Encryption-Key",
            "local",
        ] {
            assert!(check_endpoint_id(taken).is_err(), "{taken}");
        }
        for free in ["openrouter", "groq", "my-local", "local-llama"] {
            assert!(check_endpoint_id(free).is_ok(), "{free}");
        }
        assert!(api_account("CHAT-encryption-key").is_err());
    }

    #[test]
    fn keys_only_go_over_https_or_to_this_machine() {
        let none = headers(&[]);
        assert!(check_endpoint("https://openrouter.ai/api/v1", &none).is_ok());
        assert!(check_endpoint("http://localhost:11434/v1", &none).is_ok());
        assert!(check_endpoint("http://127.0.0.1:8080/v1", &none).is_ok());
        assert!(check_endpoint("http://openrouter.ai/api/v1", &none).is_err());
        assert!(check_endpoint("ftp://x/v1", &none).is_err());
        assert!(check_endpoint("not a url", &none).is_err());
    }

    #[test]
    fn credential_headers_are_refused_and_ordinary_ones_pass() {
        let url = "https://openrouter.ai/api/v1";
        assert!(check_endpoint(url, &headers(&["HTTP-Referer", "X-Title"])).is_ok());
        assert!(check_endpoint(url, &headers(&["Authorization"])).is_err());
        assert!(check_endpoint(url, &headers(&["x-api-key"])).is_err());
    }
}

// ---- language servers and the debugger --------------------------------------

/// Start the language server for `.ext` files in `root`; its messages arrive
/// on `on_event`. Returns the id `bridge_send` and `bridge_stop` take.
#[tauri::command]
pub fn lsp_start(
    app: tauri::AppHandle,
    root: String,
    ext: String,
    on_event: Channel<crate::bridge::BridgeEvent>,
) -> CmdResult<u64> {
    let root = std::path::Path::new(root.trim())
        .canonicalize()
        .map_err(err)?;
    let ext = ext.to_ascii_lowercase();
    // A language the user added wins: it may replace a built-in server.
    let cmd = match crate::packs::custom_server(&app, &root, &ext) {
        Some(cmd) => cmd?,
        None => crate::bridge::language_server(&root, &ext)?,
    };
    crate::bridge::start(cmd, move |e| {
        let _ = on_event.send(e);
    })
}

#[derive(Debug, Serialize)]
pub struct DebugStart {
    id: u64,
    /// The `launch` request's arguments, for the page to send as they are.
    launch: serde_json::Value,
}

/// Build `path` for debugging if it needs it, and start its debug adapter.
#[tauri::command]
pub async fn dap_start(
    root: String,
    path: String,
    on_event: Channel<crate::bridge::BridgeEvent>,
) -> CmdResult<DebugStart> {
    let file = crate::files::resolve(&root, &path)?;
    tauri::async_runtime::spawn_blocking(move || {
        let d = crate::bridge::debugger(&file)?;
        let id = crate::bridge::start(d.adapter, move |e| {
            let _ = on_event.send(e);
        })?;
        Ok(DebugStart {
            id,
            launch: d.launch,
        })
    })
    .await
    .map_err(err)?
}

#[tauri::command]
pub fn bridge_send(id: u64, message: String) -> CmdResult<()> {
    crate::bridge::send(id, &message)
}

#[tauri::command]
pub fn bridge_stop(id: u64) {
    crate::bridge::stop(id);
}
