//! The Tauri backend.
//!
//! Thin by design: every command translates a UI request into one `ws-core`
//! call. No business logic lives here, so the rules that matter stay in the
//! crates that have tests.
//!
//! Streaming uses a Tauri IPC channel per turn rather than global events, so
//! two conversations streaming at once cannot interleave into one another.

mod addons;
mod awake;
mod blueprint;
mod bridge;
mod commands;
mod github;
mod graph;
mod graph_builder;
mod launch;
mod packs;
mod rea;
mod run;
mod sandbox;
mod state;
mod tray;

pub use state::AppState;

// The agent's file and command tools live in `ws-tools`, shared with the CLI.
use ws_tools::{files, workspace};

// `manage` comes from the Manager trait.
use tauri::Manager as _;

/// Why Workspace could not start, for the user: a released build has no
/// console to say it in, and there is no window yet.
fn start_failure(why: &str, data: &std::path::Path) -> String {
    let keyring = if cfg!(windows) {
        "Windows Credential Manager"
    } else {
        "your desktop's keyring, which may be locked"
    };
    format!(
        "{why}\n\nYour chats and settings are in\n{}\n\nThe key to your chats is in {keyring}. If that is the trouble, put it right and start Workspace again.",
        data.display()
    )
}

/// Say why in a system dialog, then quit.
fn cannot_start(app: &tauri::AppHandle, why: &str, data: &std::path::Path) {
    use tauri_plugin_dialog::{DialogExt as _, MessageDialogKind};
    tracing::error!(error = why, "could not start");
    let quit = app.clone();
    app.dialog()
        .message(start_failure(why, data))
        .title("Workspace could not start")
        .kind(MessageDialogKind::Error)
        .show(move |_| quit.exit(1));
}

/// Build and run the desktop app.
///
/// # Panics
/// Panics if the webview is unavailable, and with it any way to show a window.
#[allow(
    clippy::expect_used,
    reason = "startup failure is fatal and documented above; there is no UI yet to report it in"
)]
pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "ws_app=info,ws_core=info,ws_providers=info".into()),
        )
        .init();

    tauri::Builder::default()
        // First, so a second launch hands over to this one and exits before
        // it opens the database.
        .plugin(tauri_plugin_single_instance::init(|app, argv, cwd| {
            // Setup ran while Workspace was open: show its chooser here instead.
            if argv.iter().any(|a| a == packs::CHOOSE_FLAG) {
                if let Err(e) = packs::open_chooser(app, false) {
                    tracing::warn!("could not open the language chooser: {e}");
                }
                return;
            }
            // It could not start, and is saying why: there is nothing to show.
            if app.try_state::<AppState>().is_none() {
                return;
            }
            // Also brings it back from the tray.
            tray::show_main(app);
            blueprint::open_from_args(app, &argv, &cwd);
            launch::open_now(app, &argv, &cwd);
        }))
        .plugin(tauri_plugin_dialog::init())
        // Blueprint windows belong to the main one, as Simulink's do to MATLAB:
        // closing it closes Workspace. It asks first about unsaved blueprints.
        .on_window_event(|window, event| {
            // The installer's chooser quits too when it was all that run showed.
            let closes_app = match window.label() {
                "main" => true,
                "languages" => packs::chooser_only(),
                _ => false,
            };
            if closes_app && matches!(event, tauri::WindowEvent::Destroyed) {
                tray::quit_now(window.app_handle());
            }
        })
        .setup(|app| {
            let state = match AppState::initialise(app) {
                Ok(state) => state,
                Err(e) => {
                    let data = app.path().app_data_dir().unwrap_or_default();
                    cannot_start(app.handle(), &e.to_string(), &data);
                    return Ok(());
                }
            };
            app.manage(state);
            let cwd = std::env::current_dir().unwrap_or_default();
            let args: Vec<String> = std::env::args().collect();
            // The main window starts hidden, so the installer's run never flashes it.
            if args.iter().any(|a| a == packs::CHOOSE_FLAG) {
                packs::open_chooser(app.handle(), true)?;
                return Ok(());
            }
            tray::show_main(app.handle());
            #[cfg(not(windows))]
            packs::offer_once(app.handle());
            blueprint::open_from_args(app.handle(), &args, &cwd.to_string_lossy());
            launch::hold(&args, &cwd.to_string_lossy());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            launch::take_launch_files,
            commands::list_conversations,
            commands::create_conversation,
            commands::load_thread,
            commands::send_message,
            commands::hide_if_working,
            commands::regenerate,
            commands::cancel_turn,
            commands::switch_model,
            commands::list_models,
            commands::worker_fallbacks,
            commands::set_worker_fallbacks,
            commands::worker_model,
            commands::set_worker_model,
            commands::role_models,
            commands::set_role_model,
            commands::set_role_fallbacks,
            commands::list_backends,
            commands::save_compat_provider,
            commands::list_compat_providers,
            commands::delete_compat_provider,
            commands::set_api_key,
            commands::has_api_key,
            commands::delete_api_key,
            commands::chat_encryption,
            packs::language_packs,
            packs::install_language_pack,
            packs::custom_languages,
            packs::add_language,
            packs::remove_language,
            commands::set_chat_encryption,
            commands::get_context_view,
            commands::siblings_of,
            commands::select_branch,
            commands::delete_conversation,
            commands::rename_conversation,
            commands::set_model_profile,
            commands::get_model_profile,
            commands::inspect_local_model,
            commands::load_local_model,
            commands::unload_local_model,
            commands::local_model_status,
            commands::resolve_approval,
            commands::answer_question,
            commands::team_note,
            commands::interrupted_team_runs,
            commands::end_team_run,
            commands::team_board,
            commands::chat_usage,
            commands::usage_since,
            commands::approval_rules,
            commands::set_approval_rules,
            commands::mcp_status,
            addons::list_skills,
            addons::create_skill,
            addons::add_skill_repo,
            addons::remove_skill,
            addons::reload_skills,
            addons::mcp_servers,
            addons::save_mcp_server,
            addons::remove_mcp_server,
            addons::add_mcp_servers,
            addons::restart_mcp,
            commands::open_graph,
            commands::build_graph,
            commands::has_graph,
            commands::list_dir,
            commands::ask_model,
            commands::lsp_start,
            commands::dap_start,
            commands::bridge_send,
            commands::bridge_stop,
            commands::search_project,
            commands::project_files,
            commands::project_symbols,
            commands::git_status,
            commands::git_diff,
            commands::git_hunks,
            commands::app_data_folder,
            commands::git_stage_hunk,
            commands::git_stage,
            commands::git_unstage,
            commands::git_commit,
            github::git_branches,
            github::git_switch,
            github::git_push,
            github::git_pull,
            github::git_clone,
            github::github_account,
            github::github_sign_in,
            github::github_sign_out,
            github::github_branch,
            github::open_github,
            github::github_agent_tools,
            github::set_github_agent_tools,
            commands::worker_changes,
            commands::worker_diff,
            commands::worker_merge,
            commands::worker_discard,
            commands::git_blame,
            commands::read_text_file,
            commands::write_text_file,
            commands::create_file,
            commands::create_dir,
            commands::rename_path,
            commands::delete_path,
            commands::terminal_open,
            commands::terminal_input,
            commands::terminal_resize,
            commands::terminal_close,
            commands::pip_install,
            commands::set_workspace,
            commands::workspace_folder,
            commands::run_file,
            commands::run_input,
            commands::run_resize,
            commands::stop_run,
            commands::undo_edit,
            blueprint::read_parts_library,
            blueprint::write_parts_library,
            blueprint::open_blueprint_window,
            blueprint::blueprint_saved_as,
            blueprint::blueprint_dirty,
            blueprint::unsaved_blueprints,
            sandbox::sandbox_run,
            sandbox::sandbox_stop,
        ])
        .run(tauri::generate_context!())
        .expect("the Tauri application failed to start");
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_start_that_fails_says_why_and_where_the_chats_are() {
        let why = "your chats are encrypted, and their key is missing";
        let said = super::start_failure(why, std::path::Path::new("the/data/folder"));
        assert!(
            said.starts_with(why) && said.contains("the/data/folder"),
            "{said}"
        );
    }
}
