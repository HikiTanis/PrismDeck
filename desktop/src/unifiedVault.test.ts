import { expect, test } from "vitest";
import { demoCatalog } from "./demo";
import { createVaultIndex, sessionCompositeKey } from "./unifiedVault";

test("deletion uses the warmed ID locator, preserving independent projects, source indexes and filtered timelines", () => {
  const cache = createVaultIndex("zh");
  const codex = demoCatalog("codex");
  const dsh = demoCatalog("dsh");
  dsh.projects[0].path = "D:/other/demo";
  codex.projects[1].sessions = [{ ...codex.projects[0].sessions[0], id: "hidden" }];
  let reads = 0;
  for (const item of [codex.projects[1].sessions[0], ...dsh.projects[0].sessions]) {
    for (const field of ["id", "updated"] as const) {
      const value = item[field];
      Object.defineProperty(item, field, { get: () => { reads++; return value; } });
    }
  }
  const original = cache.build({ codex, dsh });
  const getProject = (path: string) => original.projects.find((p) => p.path === path);
  const before = original.timeline("dsh");
  const root = sessionCompositeKey("codex", codex.home, "main-demo");
  const other = sessionCompositeKey("dsh", dsh.home, "main-demo");
  reads = 0;
  // Changes to pending / warning UI state must not rebuild session rows.
  expect(cache.build({ codex, dsh })).toBe(original);
  const reduced = cache.withoutDeleted(codex, new Set(["main-demo", "child-demo"]));
  const next = cache.build({ codex: reduced, dsh });
  expect(next.timeline("dsh")).toBe(before);
  expect(next.lookup.get(other)).toBe(original.lookup.get(other));
  expect(next.lookup.get(root)).toBeUndefined();
  expect(original.lookup.get(root)).toBeTruthy();
  expect(next.projects.find((p) => p.path === "D:/other/demo")).toBe(getProject("D:/other/demo"));
  expect(reduced.projects[1]).toBe(codex.projects[1]);
  expect(next.countsByProvider).toMatchObject({ codex: 2, dsh: 3 });
  expect(reads).toBe(0);
  expect(next.allSessions).toHaveLength(5);
  expect(next.byKey.has(root)).toBe(false);
  expect(original.allSessions).toHaveLength(7);
});

test("a verified source may rename shared projects or restore deleted IDs without stale labels or counts", () => {
  const cache = createVaultIndex("en");
  const codex = demoCatalog("codex");
  const dsh = demoCatalog("dsh");
  codex.projects[0].title = "Preferred";
  dsh.projects[0].title = "Fallback";
  const first = cache.build({ codex, dsh });
  expect(first.timeline("dsh")[0].projectTitle).toBe("Preferred");
  const reduced = cache.withoutDeleted(codex, new Set(["main-demo", "child-demo", "archive-demo"]));
  const pending = cache.build({ codex: reduced, dsh });
  expect(pending.projects[0].counts.all).toEqual({ main: 2, subagent: 1 });
  const verified = cache.build({ codex: { ...reduced, projects: [] }, dsh });
  const timeline = verified.timeline("dsh");
  expect(timeline[0].projectTitle).toBe("Fallback");
  expect(verified.lookup.get(timeline[0].key)?.projectTitle).toBe("Fallback");
  expect(first.timeline("dsh")[0].projectTitle).toBe("Preferred");
  const restored = cache.build({ codex: demoCatalog("codex"), dsh });
  expect(restored.projects[0].counts.all).toEqual({ main: 4, subagent: 2 });
  expect(restored.allSessions.map((r) => r.provider))
    .toEqual(["codex", "dsh", "codex", "dsh", "codex", "dsh"]);
  expect(restored.timeline("dsh")[0].projectTitle).toBe("演示项目");
});

test("only a matching authoritative result reuses a shared project after a receipt", () => {
  const index = createVaultIndex("zh");
  const codex = demoCatalog("codex");
  const dsh = demoCatalog("dsh");
  index.build({ codex, dsh });
  const reduced = index.withoutDeleted(codex, new Set(["main-demo", "child-demo"]));
  const pending = index.build({ codex: reduced, dsh });
  const confirmed = structuredClone(reduced);
  confirmed.warnings.push("refreshed");
  index.confirm(reduced, confirmed);
  const fresh = index.build({ codex: confirmed, dsh });
  expect(fresh.projects[0]).toBe(pending.projects[0]);
  expect(fresh.warnings).toEqual(["[codex] refreshed"]);
  const changed = structuredClone(confirmed);
  changed.projects[0].sessions[0].archived = false;
  index.confirm(confirmed, changed);
  const updated = index.build({ codex: changed, dsh });
  expect(updated.projects[0]).not.toBe(fresh.projects[0]);
  expect(updated.timeline("codex")[0].session.archived).toBe(false);
  expect(fresh.timeline("codex")[0].session.archived).toBe(true);
});
