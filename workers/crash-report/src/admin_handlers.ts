// The operator pages that sit outside the registry API: access approval, the
// audit trail, community package moderation, and the two adapters the route
// table needs to reach them (the viewer gate and the registry bindings).
import type { Env } from "./env";
import { html, redirect } from "./shell";
import { renderAudit, renderUsers, type AuditRow, type UserRow } from "./admin";
import { atLeast, logAction, sameOrigin, type Role, type User } from "./auth";
import { renderCommunity } from "./community";
import { PackageRepo } from "./registry/db/packages";
import { EventRepo } from "./registry/db/events";
import type { Bindings as RegistryBindings } from "./registry/env";
import { formObject, UserAction } from "./dashboard_queries";

export async function handleAdminUsers(request: Request, env: Env, admin: User): Promise<Response> {
  if (!sameOrigin(request)) return new Response("forbidden", { status: 403 });
  const parsed = UserAction.safeParse(await formObject(request));
  if (!parsed.success) return redirect("/admin");
  const a = parsed.data;
  if (a.userId === admin.id) return redirect("/admin");

  const target = await env.DB.prepare("SELECT email, role FROM access WHERE id = ?1")
    .bind(a.userId)
    .first<{ email: string; role: Role }>();
  if (!target) return redirect("/admin");

  if (a.action === "delete") {
    await env.DB.prepare("DELETE FROM access WHERE id = ?1").bind(a.userId).run();
    await logAction(env, admin, "delete_user", target.email);
    return redirect("/admin");
  }

  const role: Role = a.role ?? "pending";
  const now = new Date().toISOString();
  await env.DB.prepare("UPDATE access SET role = ?1, approved_at = ?2, approved_by = ?3 WHERE id = ?4")
    .bind(role, role === "pending" ? null : now, admin.email, a.userId)
    .run();
  await logAction(env, admin, "set_role", target.email, `${target.role} → ${role}`);
  return redirect("/admin");
}

export async function handleAdminList(env: Env, admin: User): Promise<Response> {
  const users = await env.DB.prepare(
    "SELECT id, email, role, created_at, approved_at FROM access ORDER BY (role = 'pending') DESC, created_at DESC",
  ).all<UserRow>();
  return html(renderUsers(admin, users.results));
}

export async function handleAdminAudit(env: Env, admin: User): Promise<Response> {
  const rows = await env.DB.prepare(
    "SELECT at, actor_email, action, target, detail FROM audit_log ORDER BY id DESC LIMIT 200",
  ).all<AuditRow>();
  return html(renderAudit(admin, rows.results));
}

export function requireViewer(user: User | null, login: string): Response | null {
  if (!user) return redirect(login);
  if (!atLeast(user.role, "viewer")) return redirect("/account");
  return null;
}

// The folded registry API runs against its own database and resolves identity
// itself; hand it the second binding plus the account/site origins it expects.
export function registryBindings(env: Env): RegistryBindings {
  return {
    DB: env.REGISTRY_DB,
    WRITE_LIMITER: env.WRITE_LIMITER,
    ACCOUNTS_ORIGIN: env.ID_ORIGIN ?? "https://id.reasonix.io",
    APP_ORIGIN: env.APP_ORIGIN ?? "https://reasonix.io",
    ALLOWED_ORIGINS: env.ALLOWED_ORIGINS ?? "https://reasonix.io,https://www.reasonix.io",
  };
}

export function communityStatus(url: URL): string {
  const s = url.searchParams.get("status") ?? "pending";
  return ["pending", "active", "hidden", "rejected"].includes(s) ? s : "pending";
}

export async function handleCommunityList(env: Env, admin: User, status: string): Promise<Response> {
  const rows = await new PackageRepo(env.REGISTRY_DB).listByStatus(status, 200);
  return html(renderCommunity(admin, rows, status));
}

export async function handleCommunityAction(
  request: Request,
  env: Env,
  admin: User,
  handle: string,
  name: string,
  action: string,
): Promise<Response> {
  if (!sameOrigin(request)) return new Response("forbidden", { status: 403 });
  const form = await formObject(request);
  const backStatus = ["pending", "active", "hidden", "rejected"].includes(form.status) ? form.status : "pending";
  const back = redirect(`/community?status=${backStatus}`);
  const slug = `${handle}/${name}`;
  const repo = new PackageRepo(env.REGISTRY_DB);
  const now = new Date().toISOString();

  if (action === "verify" || action === "unverify") {
    await repo.setVerified(slug, action === "verify", now);
    await logAction(env, admin, `pkg_${action}`, slug);
    return back;
  }
  if (action === "approve") {
    const expectedStatus = ["pending", "hidden", "rejected"].includes(form.expectedStatus)
      ? form.expectedStatus
      : "";
    if (!form.expectedVersion || !form.expectedUpdatedAt || !expectedStatus) {
      return new Response("Package review revision is missing. Refresh the review page and try again.", {
        status: 409,
      });
    }
    const row = await repo.setStatusIfCurrent(
      slug,
      "active",
      form.expectedVersion,
      form.expectedUpdatedAt,
      expectedStatus,
      now,
    );
    if (!row) {
      return new Response("Package changed since it was reviewed. Refresh and review the latest version.", {
        status: 409,
      });
    }
    // Emit the publish event only after the reviewed revision becomes public.
    await new EventRepo(env.REGISTRY_DB).log({
      type: "publish",
      packageId: row.id,
      actorHandle: row.scope_handle,
      summary: `published ${row.slug}@${row.latest_version}`,
      now,
    });
    await logAction(env, admin, "pkg_approve", slug);
    return back;
  }
  await repo.setStatus(slug, action === "reject" ? "rejected" : "hidden", now);
  await logAction(env, admin, `pkg_${action}`, slug);
  return back;
}
