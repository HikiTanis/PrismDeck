import {
  providers,
  type ArchiveFilter,
  type Catalog,
  type Language,
  type Provider,
  type Session,
} from "./types";

export const UNLINKED_PROJECT_KEY = "__unlinked__";

export const writableProviders: readonly Provider[] = [
  "codex",
  "dsh",
  "antigravity",
  "claude-code",
  "gemini-cli",
  "opencode",
];

export function isWritableProvider(provider: Provider): boolean {
  return (
    writableProviders.includes(provider)
  );
}

/** Composite session identity preserving source provider, data home, and native session ID. */
export function sessionCompositeKey(
  provider: Provider,
  home: string,
  id: string,
): string {
  return `${provider}::${home}::${id}`;
}

/**
 * Platform-aware workspace path normalization:
 * - Windows drive / UNC paths (e.g. `E:\Proj\App\`) normalize slashes and lowercase.
 * - POSIX paths (e.g. `/Users/me/App`) normalize trailing slashes while preserving case sensitivity.
 * - Missing / empty paths map to `UNLINKED_PROJECT_KEY`.
 */
export function normalizeWorkspacePath(rawPath: string | null | undefined): string {
  const trimmed = (rawPath || "").trim();
  if (!trimmed) return UNLINKED_PROJECT_KEY;
  const unified = trimmed.replace(/\\/g, "/");
  const stripped =
    unified === "/" || /^[a-zA-Z]:\/$/.test(unified)
      ? unified
      : unified.replace(/\/+$/, "");
  if (!stripped) return UNLINKED_PROJECT_KEY;
  const isWindowsPath =
    /^[a-zA-Z]:\//.test(stripped) || stripped.startsWith("//");
  return isWindowsPath ? stripped.toLocaleLowerCase() : stripped;
}

// Native Antigravity telemetry and search point to the exported transcript.
// The Windows bridge accepts only the physical .db/.pb from its own catalog.
export function matchesSessionPath(
  provider: Provider,
  home: string,
  session: Session,
  requestedPath: string,
): boolean {
  const requested = normalizeWorkspacePath(requestedPath);
  const physical = normalizeWorkspacePath(session.path);
  if (requested === physical) return true;
  const id = session.id;
  if (provider !== "antigravity" || !home || !/^[a-f0-9-]+$/i.test(id)) return false;
  const logs = `${home}/brain/${id}/.system_generated/logs`;
  const file = `${home}/conversations/${id}`;
  return (
    (requested === normalizeWorkspacePath(`${logs}/transcript.jsonl`) ||
      requested === normalizeWorkspacePath(`${logs}/transcript_full.jsonl`)) &&
    (physical === normalizeWorkspacePath(`${file}.db`) ||
      physical === normalizeWorkspacePath(`${file}.pb`))
  );
}

export function resolveTranscript(
  catalog: Catalog | undefined,
  provider: Provider,
  target: Pick<Session, "id" | "path">,
) {
  if (!catalog || catalog.provider !== provider || !target.id) return null;
  let found: { session: Session; projectId: string; home: string } | null = null;
  for (const project of catalog.projects) {
    for (const session of project.sessions) {
      if (session.id !== target.id) continue;
      if (target.path && !matchesSessionPath(provider, catalog.home, session, target.path)) continue;
      if (found || !project.id) return null;
      found = { session, projectId: project.id, home: catalog.home };
    }
  }
  return found;
}

export function basenameFromPath(path: string): string {
  const cleaned = path.replace(/\\/g, "/").replace(/\/+$/, "");
  const parts = cleaned.split("/").filter(Boolean);
  return parts[parts.length - 1] || cleaned;
}

export function pathTail(path: string, segments = 2): string {
  const cleaned = path.replace(/\\/g, "/").replace(/\/+$/, "");
  const parts = cleaned.split("/").filter(Boolean);
  if (parts.length <= 1) return cleaned;
  return parts.slice(-segments).join("/");
}

export interface UnifiedSession {
  key: string;
  provider: Provider;
  home: string;
  originalProjectId: string;
  unifiedProjectKey: string;
  projectTitle: string;
  projectPath: string;
  canBackupFiles: boolean;
  writable: boolean;
  session: Session;
}

export interface SourceProjectRef {
  provider: Provider;
  home: string;
  projectId: string;
  title: string;
  path: string;
  canBackupFiles: boolean;
  writable: boolean;
}

export interface UnifiedProject {
  key: string;
  title: string;
  path: string;
  disambiguator: string;
  unlinked: boolean;
  providers: Provider[];
  sourceProjects: SourceProjectRef[];
  sessions: UnifiedSession[];
  latestUpdated: string;
  counts: Partial<Record<Provider | "all", { main: number; subagent: number }>>;
}

export interface UnifiedVault {
  projects: UnifiedProject[];
  allSessions: UnifiedSession[];
  timeline: (filter: Provider | "all") => UnifiedSession[];
  byKey: Map<string, UnifiedSession>;
  lookup: Pick<ReadonlyMap<string, UnifiedSession>, "get">;
  countsByProvider: Record<Provider, number>;
  warnings: string[];
}

export interface OperationGroup {
  provider: Provider;
  home: string;
  ids: string[];
  projectIds?: string[];
  sessions: UnifiedSession[];
}

export interface SelectionSummary {
  totalSelected: number;
  hiddenSelected: number;
  writableSelected: number;
  readonlySelected: number;
  backupGroups: OperationGroup[];
  visibleDeleteGroups: OperationGroup[];
  visibleArchiveGroups: OperationGroup[];
  selectedByProvider: { provider: Provider; count: number; writable: boolean }[];
}

/** Compute the preview only for an open, single-source backup dialog. */
export function summarizeBackup(
  catalog: Catalog | null,
  ids: ReadonlySet<string>,
  projects: string[],
  files: boolean,
  includeDescendants: boolean,
) {
  const allowedProjects = new Set<string>();
  const selected = new Set(projects);
  const picked = new Set(ids);
  const children = new Map<string, string[]>();
  for (const project of catalog?.projects ?? []) {
    const canInclude = !files || project.canBackupFiles !== false;
    for (const session of project.sessions) {
      if (canInclude && !session.subagent) {
        allowedProjects.add(project.id);
        if (!files && selected.has(project.id)) picked.add(session.id);
      }
      if (!files && includeDescendants && session.parentId) {
        const group = children.get(session.parentId);
        if (group) group.push(session.id);
        else children.set(session.parentId, [session.id]);
      }
    }
  }
  // Set iteration also visits newly added IDs. Each parent is expanded once,
  // including for reverse-ordered chains and cyclic or duplicated records.
  for (const id of picked) {
    const group = children.get(id);
    if (group) for (const child of group) picked.add(child);
  }
  const selectedProjects = projects.filter((id) => allowedProjects.has(id));
  const selectedProjectSet = new Set(selectedProjects);
  let main = 0, sub = 0, bytes = 0;
  for (const project of catalog?.projects ?? []) {
    if (files && !selectedProjectSet.has(project.id)) continue;
    for (const session of project.sessions) {
      if (!files && !picked.has(session.id)) continue;
      if (session.subagent) sub++;
      else main++;
      bytes += session.bytes;
    }
  }
  return { allowedProjects, selectedProjects, selectedProjectSet, main, sub, bytes };
}

type Segment = {
  key: string;
  ref: SourceProjectRef;
  rows: UnifiedSession[];
};
type SourceIndex = {
  segments: Segment[];
  projectForKey: Map<string, number>;
  ambiguous: Set<string>;
  count: number;
};
type MergedProject = {
  parts: Segment[];
  project: UnifiedProject;
  byKey: Map<string, UnifiedSession>;
};

function projectOrder(a: UnifiedProject, b: UnifiedProject) {
  if ((a.sessions.length > 0) !== (b.sessions.length > 0)) return a.sessions.length ? -1 : 1;
  if (a.latestUpdated !== b.latestUpdated) return b.latestUpdated.localeCompare(a.latestUpdated);
  if (a.unlinked !== b.unlinked) return a.unlinked ? 1 : -1;
  return a.title.localeCompare(b.title);
}
function sessionOrder(a: UnifiedSession, b: UnifiedSession) {
  return b.session.updated.localeCompare(a.session.updated);
}

// Build the native-ID lookup while already visiting the list. It contains no
// delete token or file authorization. Every write still requires native review.
function indexSource(catalog: Catalog): SourceIndex {
  const { provider, home } = catalog;
  const writable = isWritableProvider(provider);
  const projectForKey = new Map<string, number>();
  const ambiguous = new Set<string>();
  let count = 0;
  const segments = catalog.projects.map((project, projectIndex) => {
    const key = normalizeWorkspacePath(project.path);
    const canBackupFiles = project.canBackupFiles !== false;
    const ref = {
      provider, home, projectId: project.id, title: project.title, path: project.path,
      canBackupFiles, writable,
    };
    const rows = project.sessions.map((session) => {
      let id = sessionCompositeKey(provider, home, session.id);
      if (projectForKey.has(id)) {
        ambiguous.add(id);
        if (session.path) id += "::" + session.path;
      }
      projectForKey.set(id, projectIndex);
      return {
        key: id, provider, home, originalProjectId: project.id, unifiedProjectKey: key,
        projectTitle: project.title, projectPath: project.path, canBackupFiles, writable, session,
      };
    });
    count += rows.length;
    return { key, ref, rows };
  });
  return { segments, projectForKey, ambiguous, count };
}

function mergeProject(parts: Segment[], lang: Language): MergedProject {
  const { key, ref } = parts[0];
  const unlinked = key === UNLINKED_PROJECT_KEY;
  const title = unlinked ? (lang === "zh" ? "未关联项目" : "Unlinked sessions")
    : ref.title.trim() || basenameFromPath(ref.path);
  const path = ref.path?.trim() ? ref.path : "";
  const project: UnifiedProject = {
    key, title, path, disambiguator: "", unlinked, providers: [], sourceProjects: [],
    sessions: [], latestUpdated: "", counts: {},
  };
  const byKey = new Map<string, UnifiedSession>();
  for (const part of parts) {
    const provider = part.ref.provider;
    if (!project.providers.includes(provider)) project.providers.push(provider);
    project.sourceProjects.push(part.ref);
    for (const row of part.rows) {
      const item = row.projectTitle === title && row.projectPath === path
        ? row : { ...row, projectTitle: title, projectPath: path };
      project.sessions.push(item);
      byKey.set(item.key, item);
      const kind = item.session.subagent ? "subagent" : "main";
      (project.counts.all ??= { main: 0, subagent: 0 })[kind]++;
      (project.counts[provider] ??= { main: 0, subagent: 0 })[kind]++;
      if (item.session.updated > project.latestUpdated) project.latestUpdated = item.session.updated;
    }
  }
  project.sessions.sort(sessionOrder);
  return { parts, project, byKey };
}

/** Scoped to one gateway/language. Catalogs and completed views are immutable.
 * Keep only the last set of merged projects and weakly held source indexes. */
export function createVaultIndex(lang: Language) {
  const sources = new WeakMap<Catalog, SourceIndex>();
  const ordered = new WeakMap<SourceIndex, { labels: string[]; rows: UnifiedSession[] }>();
  let previous = new Map<string, MergedProject>();
  let last: { catalogs: (Catalog | undefined)[]; view: UnifiedVault } | undefined;
  function source(catalog: Catalog) {
    let index = sources.get(catalog);
    if (!index) {
      index = indexSource(catalog);
      sources.set(catalog, index);
    }
    return index;
  }

  // A recheck always supplies the authoritative catalog. Reuse only the
  // display index when every returned project and session still agrees with
  // the receipt. Warnings are read from the new catalog, not from this index.
  function confirm(previous: Catalog, current: Catalog) {
    const indexed = sources.get(previous);
    if (!indexed || previous.provider !== current.provider || previous.home !== current.home ||
        previous.projects.length !== current.projects.length) return;
    for (let i = 0; i < current.projects.length; i++) {
      const before = previous.projects[i], after = current.projects[i];
      if (before.id !== after.id || before.title !== after.title || before.path !== after.path ||
          before.canBackupFiles !== after.canBackupFiles || before.sessions.length !== after.sessions.length) return;
      for (let j = 0; j < after.sessions.length; j++) {
        const left = before.sessions[j], right = after.sessions[j];
        const keys = Object.keys(left) as (keyof Session)[];
        if (keys.length !== Object.keys(right).length ||
            keys.some((k) => !Object.hasOwn(right, k) || left[k] !== right[k])) return;
      }
    }
    sources.set(current, indexed);
  }

  function withoutDeleted(catalog: Catalog, ids: ReadonlySet<string>): Catalog {
    if (!ids.size) return catalog;
    const index = source(catalog);
    const affected = new Set<number>();
    const removed = new Set<string>();
    for (const id of ids) {
      const key = sessionCompositeKey(catalog.provider, catalog.home, id);
      const project = index.projectForKey.get(key);
      if (project === undefined || index.ambiguous.has(key)) continue;
      affected.add(project);
      removed.add(key);
    }
    if (!affected.size) return catalog;
    let count = index.count;
    const projects = catalog.projects.slice();
    const segments = index.segments.map((part, i) => {
      if (!affected.has(i)) return part;
      const rows = part.rows.filter((row) => !removed.has(row.key) || !ids.has(row.session.id));
      if (rows.length === part.rows.length) return part;
      count -= part.rows.length - rows.length;
      projects[i] = { ...projects[i], sessions: rows.map((row) => row.session) };
      return { ...part, rows };
    });
    if (count === index.count) return catalog;
    const patched = { ...catalog, projects };
    // The stable locator only points to a project. Its current row map still
    // has to match, so a removed row can no longer resolve to a selection.
    sources.set(patched, { ...index, count, segments });
    return patched;
  }

  function build(catalogs: Partial<Record<Provider, Catalog>>): UnifiedVault {
    const inputs = providers.map((p) => catalogs[p]);
    if (last && inputs.every((cat, i) => cat === last!.catalogs[i])) return last.view;
    const parts = new Map<string, Segment[]>();
    const indexes = new Map<Provider, SourceIndex>();
    const warnings: string[] = [];
    const countsByProvider = {} as Record<Provider, number>;
    for (const p of providers) {
      const catalog = catalogs[p];
      countsByProvider[p] = 0;
      if (!catalog) continue;
      const index = source(catalog);
      indexes.set(p, index);
      countsByProvider[p] = index.count;
      for (const w of catalog.warnings || []) warnings.push("[" + p + "] " + w);
      for (const segment of index.segments) {
        const group = parts.get(segment.key);
        if (group) group.push(segment);
        else parts.set(segment.key, [segment]);
      }
    }
    const groups = new Map<string, MergedProject>();
    const titles = new Map<string, number>();
    for (const [key, group] of parts) {
      const prior = previous.get(key);
      const same = prior && group.length === prior.parts.length && group.every((part, i) => part === prior.parts[i]);
      const merged = same ? prior : mergeProject(group, lang);
      groups.set(key, merged);
      if (!merged.project.unlinked) {
        const title = merged.project.title.toLocaleLowerCase();
        titles.set(title, (titles.get(title) ?? 0) + 1);
      }
    }
    const projects = Array.from(groups.values(), (group) => {
      const { project } = group;
      const suffix = !project.unlinked && (titles.get(project.title.toLocaleLowerCase()) ?? 0) > 1
        ? pathTail(project.path, 2) : "";
      if (suffix === project.disambiguator) return project;
      const renamed = { ...project, disambiguator: suffix };
      groups.set(project.key, { ...group, project: renamed });
      return renamed;
    }).sort(projectOrder);
    previous = groups;
    const lookup = {
      get(key: string) {
        const provider = key.slice(0, key.indexOf("::")) as Provider;
        const index = indexes.get(provider);
        const position = index?.projectForKey.get(key);
        if (position === undefined || !index) return undefined;
        return groups.get(index.segments[position].key)?.byKey.get(key);
      },
    };
    // Keep native provider/project order for tied timestamps. Project view
    // never needs to allocate or sort the global timeline.
    function sourceTimeline(index: SourceIndex) {
      // A higher-priority source can rename a shared project without changing
      // this source's files. Never reuse old display names in that case.
      const labels: string[] = [];
      for (const part of index.segments) {
        const { title, path } = groups.get(part.key)!.project;
        labels.push(title, path);
      }
      const cached = ordered.get(index);
      if (cached && labels.every((v, i) => cached.labels[i] === v)) return cached.rows;
      const rows: UnifiedSession[] = [];
      for (const part of index.segments) {
        const { title, path } = groups.get(part.key)!.project;
        for (const item of part.rows) {
          rows.push(item.projectTitle === title && item.projectPath === path
            ? item : { ...item, projectTitle: title, projectPath: path });
        }
      }
      rows.sort(sessionOrder);
      ordered.set(index, { labels, rows });
      return rows;
    }
    let all: UnifiedSession[] | undefined;
    function timeline(filter: Provider | "all") {
      if (filter !== "all") {
        const index = indexes.get(filter);
        return index ? sourceTimeline(index) : [];
      }
      if (!all) {
        const runs = Array.from(indexes.values(), sourceTimeline);
        all = runs.length === 1 ? runs[0] : runs.flat().sort(sessionOrder);
      }
      return all;
    }
    let byKey: Map<string, UnifiedSession> | undefined;
    const view: UnifiedVault = {
      projects, countsByProvider, warnings, lookup, timeline,
      get allSessions() { return timeline("all"); },
      get byKey() {
        if (!byKey) {
          byKey = new Map();
          for (const group of groups.values()) for (const [k, row] of group.byKey) byKey.set(k, row);
        }
        return byKey;
      },
    };
    last = { catalogs: inputs, view };
    return view;
  }
  return { build, withoutDeleted, confirm };
}

export function buildUnifiedVault(
  catalogs: Partial<Record<Provider, Catalog>>,
  lang: Language,
): UnifiedVault {
  return createVaultIndex(lang).build(catalogs);
}

export function filterUnifiedSessions(
  items: UnifiedSession[],
  sourceFilter: "all" | Provider,
  kind: "main" | "subagent",
  archive: ArchiveFilter,
  query: string,
): UnifiedSession[] {
  const needle = query.trim().toLocaleLowerCase();
  return items.filter((item) => {
    if (sourceFilter !== "all" && item.provider !== sourceFilter) return false;
    if (item.session.subagent !== (kind === "subagent")) return false;
    if (archive !== "all" && item.session.archived !== (archive === "archived"))
      return false;
    if (!needle) return true;
    return [
      item.session.title,
      item.session.id,
      item.session.path,
      item.projectTitle,
      item.projectPath,
    ].some((v) => v.toLocaleLowerCase().includes(needle));
  });
}

function groupByProviderHome(items: UnifiedSession[]): OperationGroup[] {
  const map = new Map<string, { group: OperationGroup; seen: Set<string> }>();
  const groups: OperationGroup[] = [];
  for (const item of items) {
    const k = `${item.provider}::${item.home}`;
    let entry = map.get(k);
    if (!entry) {
      const group: OperationGroup = {
        provider: item.provider,
        home: item.home,
        ids: [],
        sessions: [],
      };
      entry = { group, seen: new Set() };
      map.set(k, entry);
      groups.push(group);
    }
    if (!entry.seen.has(item.session.id)) {
      entry.seen.add(item.session.id);
      entry.group.ids.push(item.session.id);
      entry.group.sessions.push(item);
    }
  }
  return groups;
}

export function summarizeSelection(
  selectedKeys: Set<string>,
  visibleSessions: UnifiedSession[],
  byKey: Pick<ReadonlyMap<string, UnifiedSession>, "get">,
): SelectionSummary {
  const selectedAll: UnifiedSession[] = [];
  for (const key of selectedKeys) {
    const item = byKey.get(key);
    if (item) selectedAll.push(item);
  }

  // Keep operation order identical to the filtered list, including offscreen rows.
  const visibleArchivable = selectedAll.length
    ? visibleSessions.filter((s) => selectedKeys.has(s.key))
    : [];
  const visibleSet = new Set(visibleArchivable.map((s) => s.key));
  const hiddenSelected = selectedAll.filter((s) => !visibleSet.has(s.key)).length;
  const writableAll = selectedAll.filter((s) => s.writable);
  const readonlySelected = selectedAll.length - writableAll.length;
  // All 6 writable harnesses support exporting explicitly selected sessions (including subagents and descendant trees).
  const exportable = writableAll;
  const visibleWritable = visibleArchivable.filter((s) => s.writable);

  const countMap = new Map<Provider, { count: number; writable: boolean }>();
  for (const s of selectedAll) {
    const prev = countMap.get(s.provider) ?? { count: 0, writable: s.writable };
    prev.count += 1;
    countMap.set(s.provider, prev);
  }
  const selectedByProvider = [...countMap.entries()].map(
    ([provider, info]) => ({ provider, ...info }),
  );

  return {
    totalSelected: selectedAll.length,
    hiddenSelected,
    writableSelected: writableAll.length,
    readonlySelected,
    backupGroups: groupByProviderHome(exportable),
    visibleDeleteGroups: groupByProviderHome(visibleWritable),
    visibleArchiveGroups: groupByProviderHome(visibleArchivable),
    selectedByProvider,
  };
}
