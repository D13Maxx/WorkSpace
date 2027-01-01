// Which picked models are still on offer. Types only from ./api, so the tests can load it.
import type { ModelChoice, ModelOption, RoleModel } from "./api";

export const modelKey = (m: ModelChoice) => `${m.backend}/${m.model_id}`;

/**
 * Whether a picked model can no longer be used: its provider gave its list,
 * and the model is not on it. A provider that gave none (offline) says nothing.
 */
export function gone(models: ModelOption[], m: ModelChoice): boolean {
  return models.some((o) => o.backend === m.backend && o.listed) && !models.some((o) => modelKey(o) === modelKey(m));
}

/** The team's picks that can no longer be used, each with where it is picked. */
export function goneFromTeam(
  models: ModelOption[],
  worker: ModelChoice | null,
  shared: ModelChoice[],
  roles: RoleModel[],
): string[] {
  const picks: [string, ModelChoice][] = [
    ...(worker ? [["every worker", worker] as [string, ModelChoice]] : []),
    ...shared.map((m): [string, ModelChoice] => ["shared fallback", m]),
    ...roles.flatMap((r) => [
      ...(r.model ? [[r.role, r.model] as [string, ModelChoice]] : []),
      ...r.fallbacks.map((m): [string, ModelChoice] => [`${r.role} fallback`, m]),
    ]),
  ];
  return picks.filter(([, m]) => gone(models, m)).map(([where, m]) => `${where}: ${m.model_id}`);
}
