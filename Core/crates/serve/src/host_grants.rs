//! What the host opened on behalf of its one local client (Go `hostGrants`,
//! providers.go:28-34). The five surfaces travel together because they are one
//! decision — "this server is a window, not a network service" — and the zero
//! value denies, so a boot that states nothing edits nothing.
//!
//! The other half of the model lives in `reach.rs`: the reach tables say which
//! routes a paired device may knock on, and this says which of them the host
//! opened at all. A grant is read through `at`, so a device reaching the same
//! kernel holds none of it whatever the window was granted.
//!
//! This slice ports the grant behind Go's eight provider-edit, one
//! context-window, three MCP handler checks, the boundary panes' six
//! `providerEdit` checks, and the tool-boundary panes' three
//! (`tool_settings.go:19`, `config_file.go:17-19`, :30). The table is
//! declared and verified the way `route_census.rs` declares the mounted
//! registrations.

use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;

use crate::reach::host_reach;
use crate::refuse::{
    BROWSER_TOOLS_EDITING_DISABLED, CONFIG_EDITING_DISABLED, DEFAULT_MODE_EDITING_DISABLED,
    DOCUMENT_NO_WINDOW, EDITOR_NO_WINDOW, MCP_EDITING_DISABLED, MODS_EDITING_DISABLED,
    OBSERVABILITY_EDITING_DISABLED, PEER_EDITING_DISABLED, PERMISSIONS_EDITING_DISABLED,
    PLAN_APPROVAL_EDITING_DISABLED, PRESENT_FILES_EDITING_DISABLED, PROVIDER_EDITING_DISABLED,
    ROLES_EDITING_DISABLED, Reason, SANDBOX_EDITING_DISABLED, SCHEDULE_EDITING_DISABLED,
    SHELL_EDITING_DISABLED, STORAGE_MOVING_DISABLED, SUBAGENT_CLAIMS_EDITING_DISABLED,
    TOOLS_EDITING_DISABLED, WEB_ACCESS_EDITING_DISABLED, WORKSPACE_ROOTS_EDITING_DISABLED,
    WRITE_LEASE_EDITING_DISABLED, refuse_response,
};

/// One surface the host may open. Named for the Go field it mirrors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantField {
    /// Go `hostGrants.workspaceSwitch`.
    WorkspaceSwitch,
    /// Go `hostGrants.accountAuth`.
    AccountAuth,
    /// Go `hostGrants.providerEdit`.
    ProviderEdit,
    /// Go `hostGrants.localDesktop`.
    LocalDesktop,
    /// Go `hostGrants.installReport`.
    InstallReport,
}

/// The surfaces a host opens on behalf of its one local client (Go
/// `hostGrants`). `Default` is every surface off: a host that never asked, and
/// every paired device, hold nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HostGrants {
    pub workspace_switch: bool,
    pub account_auth: bool,
    pub provider_edit: bool,
    pub local_desktop: bool,
    pub install_report: bool,
}

impl HostGrants {
    /// The all-denied answer, spelled once so a call site never picks which
    /// fields to leave out.
    pub const NONE: Self = Self {
        workspace_switch: false,
        account_auth: false,
        provider_edit: false,
        local_desktop: false,
        install_report: false,
    };

    pub fn allows(self, field: GrantField) -> bool {
        match field {
            GrantField::WorkspaceSwitch => self.workspace_switch,
            GrantField::AccountAuth => self.account_auth,
            GrantField::ProviderEdit => self.provider_edit,
            GrantField::LocalDesktop => self.local_desktop,
            GrantField::InstallReport => self.install_report,
        }
    }

    /// Go `Server.AllowWorkspaceSwitch`.
    pub const fn allow_workspace_switch(mut self) -> Self {
        self.workspace_switch = true;
        self
    }

    /// Go `Server.AllowAccountAuth`.
    pub const fn allow_account_auth(mut self) -> Self {
        self.account_auth = true;
        self
    }

    /// Go `Server.AllowProviderEdit`: adding a source writes an API key into
    /// this machine's credential store.
    pub const fn allow_provider_edit(mut self) -> Self {
        self.provider_edit = true;
        self
    }

    /// Go `Server.AllowLocalDesktop`.
    pub const fn allow_local_desktop(mut self) -> Self {
        self.local_desktop = true;
        self
    }

    /// Go `Server.AllowMarketInstallReport`.
    pub const fn allow_market_install_report(mut self) -> Self {
        self.install_report = true;
        self
    }

    /// Go `hostGrants.at` (reach.go:54-58): what this host opened, as seen by
    /// this request. One condition — a paired device holds none of it, so the
    /// reach decision stays in `host_reach` and is never re-derived here.
    pub fn at(self, request: &Request) -> Self {
        if host_reach(request) {
            self
        } else {
            Self::NONE
        }
    }
}

/// One gated registration: the verb and path, the surface it rides, and the
/// family code and sentence Go answers with at that handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrantRoute {
    pub method: &'static str,
    pub path: &'static str,
    pub grant: GrantField,
    pub code: &'static str,
    pub message: &'static str,
}

const PROVIDER_DISABLED: &str = "provider editing is not enabled on this server";
const MCP_FOLLOW_DISABLED: &str = "MCP settings cannot be changed by this client";
const MCP_SIGNIN_DISABLED: &str = "MCP sign-in is not enabled for this client";
const PLAN_APPROVAL_DISABLED: &str = "plan-approval editing is not enabled on this server";
const DEFAULT_MODE_DISABLED: &str = "default-mode editing is not enabled on this server";
const SUBAGENT_CLAIMS_DISABLED: &str = "sub-agent claim editing is not enabled on this server";
const WRITE_LEASE_DISABLED: &str = "write-lease editing is not enabled on this server";
const BROWSER_TOOLS_DISABLED: &str = "browser tool editing is not enabled on this server";
const PRESENT_FILES_DISABLED: &str = "file-delivery tool editing is not enabled on this server";
const TOOLS_DISABLED_MSG: &str = "tool editing is not enabled on this server";
const CONFIG_EDITING_MSG: &str = "config editing is not enabled on this server";
const OBSERVABILITY_DISABLED: &str = "trace export settings are not editable by this client";
const MODS_DISABLED_MSG: &str = "mod settings are not enabled for this client";
const WEB_ACCESS_DISABLED: &str =
    "web search and fetch settings editing is not enabled on this server";
const WORKSPACE_ROOTS_DISABLED_MSG: &str = "workspace folder editing is not enabled on this server";
const SANDBOX_DISABLED_MSG: &str = "sandbox editing is not enabled on this server";
const SCHEDULES_DISABLED_MSG: &str = "scheduled runs are not editable by this client";
const STORAGE_MOVE_DISABLED: &str = "moving data is not enabled on this server";
const SHELL_EDITING_MSG: &str = "shell editing is not enabled on this server";
const PEER_MESSAGES_DISABLED_MSG: &str =
    "messages between sessions are not enabled for this client";
const EDITOR_NO_WINDOW_MSG: &str = "this kernel has no window to open an editor from";
const DOCUMENT_NO_WINDOW_MSG: &str = "this kernel has no window to open a document from";
const PERMISSIONS_DISABLED_MSG: &str = "permission editing is not enabled on this server";
const ROLES_DISABLED_MSG: &str = "role editing is not enabled on this server";

const fn gated(
    path: &'static str,
    grant: GrantField,
    code: &'static str,
    message: &'static str,
) -> GrantRoute {
    GrantRoute {
        method: "POST",
        path,
        grant,
        code,
        message,
    }
}

/// The read twin: Go gates GET `configProblem` with the same check it opens
/// the repair with (config_file.go:17-19), so a GET row is declared, never
/// inferred from a POST row's path.
const fn gated_get(
    path: &'static str,
    grant: GrantField,
    code: &'static str,
    message: &'static str,
) -> GrantRoute {
    GrantRoute {
        method: "GET",
        path,
        grant,
        code,
        message,
    }
}

/// The routes this build mounts that Go opens only to the window. Declared
/// rather than inferred: `tests/host_grants.rs::every_grant_row_names_a_mounted_route`
/// fails a row whose path the census no longer carries, so a renamed route
/// cannot leave the guard guarding nothing.
///
/// Rows Go gates that this kernel has no route for stay out of this table until
/// their slice lands — an invented path would read as a ported surface.
pub static GRANT_ROUTES: &[GrantRoute] = &[
    // providers.go:319 (save), :264 (probe), :397 (remove)
    gated(
        "/providers",
        GrantField::ProviderEdit,
        PROVIDER_EDITING_DISABLED,
        PROVIDER_DISABLED,
    ),
    gated(
        "/providers/probe",
        GrantField::ProviderEdit,
        PROVIDER_EDITING_DISABLED,
        PROVIDER_DISABLED,
    ),
    gated(
        "/providers/remove",
        GrantField::ProviderEdit,
        PROVIDER_EDITING_DISABLED,
        PROVIDER_DISABLED,
    ),
    // provider_edit.go:24, provider_rename.go:17, provider_presets.go:41
    gated(
        "/providers/edit",
        GrantField::ProviderEdit,
        PROVIDER_EDITING_DISABLED,
        PROVIDER_DISABLED,
    ),
    gated(
        "/providers/display-name",
        GrantField::ProviderEdit,
        PROVIDER_EDITING_DISABLED,
        PROVIDER_DISABLED,
    ),
    gated(
        "/providers/presets/install",
        GrantField::ProviderEdit,
        PROVIDER_EDITING_DISABLED,
        PROVIDER_DISABLED,
    ),
    // provider_check.go:92 and provider_health.go:20
    gated(
        "/providers/check",
        GrantField::ProviderEdit,
        PROVIDER_EDITING_DISABLED,
        PROVIDER_DISABLED,
    ),
    // provider_check.go:239: the model check is a billable dial, gated like
    // the listing check beside it.
    gated(
        "/providers/check/model",
        GrantField::ProviderEdit,
        PROVIDER_EDITING_DISABLED,
        PROVIDER_DISABLED,
    ),
    gated(
        "/providers/health",
        GrantField::ProviderEdit,
        PROVIDER_EDITING_DISABLED,
        PROVIDER_DISABLED,
    ),
    gated(
        "/providers/health/settings",
        GrantField::ProviderEdit,
        PROVIDER_EDITING_DISABLED,
        PROVIDER_DISABLED,
    ),
    // context_window.go:51 gates on providerEdit and spells the provider code.
    gated(
        "/context/window",
        GrantField::ProviderEdit,
        PROVIDER_EDITING_DISABLED,
        PROVIDER_DISABLED,
    ),
    // mcp_follow.go:16
    gated(
        "/mcp/follow",
        GrantField::ProviderEdit,
        MCP_EDITING_DISABLED,
        MCP_FOLLOW_DISABLED,
    ),
    // mcp_signin.go:35, :54
    gated(
        "/mcp/signin",
        GrantField::ProviderEdit,
        MCP_EDITING_DISABLED,
        MCP_SIGNIN_DISABLED,
    ),
    gated(
        "/mcp/upgrade",
        GrantField::ProviderEdit,
        MCP_EDITING_DISABLED,
        MCP_SIGNIN_DISABLED,
    ),
    // plan_approval.go:17 gates on providerEdit: auto lets a plan start
    // executing without a click.
    gated(
        "/plan-approval",
        GrantField::ProviderEdit,
        PLAN_APPROVAL_EDITING_DISABLED,
        PLAN_APPROVAL_DISABLED,
    ),
    // default_mode_settings.go:17 gates on providerEdit: the mode decides how a
    // new conversation starts, which is the owner's choice.
    gated(
        "/default-mode",
        GrantField::ProviderEdit,
        DEFAULT_MODE_EDITING_DISABLED,
        DEFAULT_MODE_DISABLED,
    ),
    // boundary.go:177 gates on providerEdit: the browser tools are this machine's
    // CDP and egress surface, so a networked client cannot open them for it.
    gated(
        "/browser-tools",
        GrantField::ProviderEdit,
        BROWSER_TOOLS_EDITING_DISABLED,
        BROWSER_TOOLS_DISABLED,
    ),
    // present_files_settings.go:14 gates on providerEdit: the delivery tool decides
    // which host paths a turn may hand the user as files.
    gated(
        "/present-files",
        GrantField::ProviderEdit,
        PRESENT_FILES_EDITING_DISABLED,
        PRESENT_FILES_DISABLED,
    ),
    // boundary.go:211 gates on providerEdit: optimistic lets sub-agents write
    // beside each other without a fence.
    gated(
        "/subagent-claims",
        GrantField::ProviderEdit,
        SUBAGENT_CLAIMS_EDITING_DISABLED,
        SUBAGENT_CLAIMS_DISABLED,
    ),
    // boundary.go:247 gates on providerEdit: optimistic lets two sessions write
    // one file with the last write winning.
    gated(
        "/write-lease",
        GrantField::ProviderEdit,
        WRITE_LEASE_EDITING_DISABLED,
        WRITE_LEASE_DISABLED,
    ),
    // tool_settings.go:19 gates the save on providerEdit: removing a tool
    // changes what every later turn may do.
    gated(
        "/tools/disabled",
        GrantField::ProviderEdit,
        TOOLS_EDITING_DISABLED,
        TOOLS_DISABLED_MSG,
    ),
    // config_file.go:17-19 and :30 gate both verbs on providerEdit: the file
    // is every provider's keys and every pane's render.
    gated_get(
        "/config/problem",
        GrantField::ProviderEdit,
        CONFIG_EDITING_DISABLED,
        CONFIG_EDITING_MSG,
    ),
    gated(
        "/config/repair",
        GrantField::ProviderEdit,
        CONFIG_EDITING_DISABLED,
        CONFIG_EDITING_MSG,
    ),
    // agent_presets.go:59-77: `agentPresetEdit` gates every preset mutation on
    // providerEdit and refuses with `config.editing_disabled`, because the chosen
    // default is the composition every later turn of this machine runs.
    gated(
        "/agent-presets/default",
        GrantField::ProviderEdit,
        CONFIG_EDITING_DISABLED,
        CONFIG_EDITING_MSG,
    ),
    // observability.go:26 gates on providerEdit: turning the export on or
    // moving it decides where a run's structure is sent, which a networked
    // client must not do.
    gated(
        "/observability",
        GrantField::ProviderEdit,
        OBSERVABILITY_EDITING_DISABLED,
        OBSERVABILITY_DISABLED,
    ),
    // mods.go:38 gates on providerEdit: turning mods on lets code an
    // installed package ships run on this machine, which a networked client
    // must not decide for the machine's owner.
    gated(
        "/mods/settings",
        GrantField::ProviderEdit,
        MODS_EDITING_DISABLED,
        MODS_DISABLED_MSG,
    ),
    // web_access_settings.go:26 gates on providerEdit: a standing consent to
    // be charged and the address queries go to are the window's to set.
    gated(
        "/web-access-settings",
        GrantField::ProviderEdit,
        WEB_ACCESS_EDITING_DISABLED,
        WEB_ACCESS_DISABLED,
    ),
    // web_access_settings.go:53: the probe dials the saved instance, so it
    // rides the same gate as the save that sets the address.
    gated(
        "/web-access-settings/probe",
        GrantField::ProviderEdit,
        WEB_ACCESS_EDITING_DISABLED,
        WEB_ACCESS_DISABLED,
    ),
    // workspace_roots.go:70 gates the widening POST on providerEdit: a folder
    // added beside the workspace is a standing write grant on this machine.
    // The remove (POST /workspace/roots/remove) narrows and stays ungated.
    gated(
        "/workspace/roots",
        GrantField::ProviderEdit,
        WORKSPACE_ROOTS_EDITING_DISABLED,
        WORKSPACE_ROOTS_DISABLED_MSG,
    ),
    // boundary.go:141 gates the jail write on providerEdit: widening where a
    // confined command may write is the same standing grant, and a networked
    // client must not move it for the machine's owner.
    gated(
        "/sandbox",
        GrantField::ProviderEdit,
        SANDBOX_EDITING_DISABLED,
        SANDBOX_DISABLED_MSG,
    ),
    // schedules.go:75 (create) and :100 (resume-all) start unattended spending;
    // the per-schedule resume/renew ride the same check in the handler, a
    // parameterized path not being nameable here.
    gated(
        "/schedules",
        GrantField::ProviderEdit,
        SCHEDULE_EDITING_DISABLED,
        SCHEDULES_DISABLED_MSG,
    ),
    gated(
        "/schedules/resume-all",
        GrantField::ProviderEdit,
        SCHEDULE_EDITING_DISABLED,
        SCHEDULES_DISABLED_MSG,
    ),
    // storage.go:190 gates the move on providerEdit before it reads the body:
    // relocating a root rewrites where every later run finds this machine's
    // data. The reads and the dry-run plan stay open, as they are there.
    gated(
        "/storage/move",
        GrantField::ProviderEdit,
        STORAGE_MOVING_DISABLED,
        STORAGE_MOVE_DISABLED,
    ),
    // frontend/serve/shell.go:24-25: which program the agent's commands are handed to is the
    // machine's own config; the read half (frontend/serve/shell.go:14) is ungated on both sides.
    gated(
        "/shell",
        GrantField::ProviderEdit,
        SHELL_EDITING_DISABLED,
        SHELL_EDITING_MSG,
    ),
    // peers.go:44-47: turning messaging on opens this machine to its other
    // sessions, so a networked client does not decide it. The read (peers.go:36)
    // is ungated on both sides, as it is there.
    gated(
        "/peers/settings",
        GrantField::ProviderEdit,
        PEER_EDITING_DISABLED,
        PEER_MESSAGES_DISABLED_MSG,
    ),
    // peers.go:89-92: a sent message becomes another session's input, so the same
    // grant gates the write Go gates it with. The list (peers.go:29) is ungated.
    gated(
        "/peers/send",
        GrantField::ProviderEdit,
        PEER_EDITING_DISABLED,
        PEER_MESSAGES_DISABLED_MSG,
    ),
    // editor.go:28 and open_document.go:38 gate on `localDesktop`, not
    // `providerEdit`: these start a program on the machine behind the window, so
    // a server reached over the network would open windows nobody is sitting at.
    gated(
        "/workspace/editor",
        GrantField::LocalDesktop,
        EDITOR_NO_WINDOW,
        EDITOR_NO_WINDOW_MSG,
    ),
    gated(
        "/workspace/open-document",
        GrantField::LocalDesktop,
        DOCUMENT_NO_WINDOW,
        DOCUMENT_NO_WINDOW_MSG,
    ),
    // boundary.go:54 gates the list save on providerEdit: these decide what the
    // agent may do to this machine's files, so a networked client must not be
    // able to widen its own boundary. The revoke is ungated on both sides.
    gated(
        "/permissions",
        GrantField::ProviderEdit,
        PERMISSIONS_EDITING_DISABLED,
        PERMISSIONS_DISABLED_MSG,
    ),
    // roles.go:164 and :87 both gate on providerEdit: the role table is the config
    // of the machine running the kernel, exactly like the lists above.
    gated(
        "/roles",
        GrantField::ProviderEdit,
        ROLES_EDITING_DISABLED,
        ROLES_DISABLED_MSG,
    ),
    gated(
        "/roles/overrides/clear",
        GrantField::ProviderEdit,
        ROLES_EDITING_DISABLED,
        ROLES_DISABLED_MSG,
    ),
];

/// Go `refuse(w, 403, code, msg, nil)`: a grant site sends no params, because
/// there is nothing the caller could act on beyond the code.
fn grant_refusal(row: &GrantRoute) -> Response {
    refuse_response(StatusCode::FORBIDDEN, &Reason::new(row.code, row.message))
}

/// The check every Go gated handler opens with, mounted once over the table so
/// each route in it — and every row added later — inherits the judgement.
///
/// Mounted innermost on purpose: Go's check lives inside the handler, so a
/// device the reach tables already turn away keeps answering its reach code.
/// The runtime and machine-settings prefixes are cut first because Go's pane
/// muxes dispatch into the same handler, which carries the same check; a HEAD
/// is judged as the GET it stands for.
pub(crate) async fn grant_gate_middleware(
    State(state): State<crate::router::RouterState>,
    request: Request,
    next: Next,
) -> Response {
    let path = crate::machine::without_settings_prefix(&crate::reach::without_runtime_prefix(
        &crate::reach::clean_path(request.uri().path()),
    ));
    let method = if request.method() == Method::HEAD {
        "GET"
    } else {
        request.method().as_str()
    };
    if let Some(row) = GRANT_ROUTES
        .iter()
        .find(|row| row.method == method && row.path == path)
        && !state.grants.at(&request).allows(row.grant)
    {
        return grant_refusal(row);
    }
    next.run(request).await
}
