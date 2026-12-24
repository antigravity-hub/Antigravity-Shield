/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
import { SkillItem, SkillAuditEntry, SkillAuditStatus, McpServerItem, RuleItem, WorkspaceExclusion } from '../types/ecosystem';
import { resolveSkillManifest } from './skillManifestResolver';
import { isTauri } from '../utils/env';

const STORAGE_KEY_SKILL_OVERRIDES = 'antigravity_skill_overrides_v1';
const STORAGE_KEY_SKILLS_LEGACY = 'antigravity_ecosystem_skills_v1';
const STORAGE_KEY_MCP = 'antigravity_ecosystem_mcp_v1';
const STORAGE_KEY_RULES = 'antigravity_ecosystem_rules_v1';
const STORAGE_KEY_EXCLUSIONS = 'antigravity_ecosystem_exclusions_v1';

export function getSkillOverrides(): Record<string, Partial<SkillItem>> {
  try {
    const raw = localStorage.getItem(STORAGE_KEY_SKILL_OVERRIDES);
    if (raw) {
      return JSON.parse(raw);
    }
    // Backward-compatibility: migrate legacy array once if present
    const legacy = localStorage.getItem(STORAGE_KEY_SKILLS_LEGACY);
    if (legacy) {
      const parsed = JSON.parse(legacy);
      const overrides: Record<string, Partial<SkillItem>> = {};
      if (Array.isArray(parsed)) {
        parsed.forEach((s: any) => {
          if (s && s.id && (s.isInstalled || s.isEnabled !== undefined)) {
            overrides[s.id] = {
              isInstalled: s.isInstalled,
              isEnabled: s.isEnabled,
              installPath: s.installPath || s.localPath,
            };
          }
        });
      }
      localStorage.removeItem(STORAGE_KEY_SKILLS_LEGACY);
      localStorage.setItem(STORAGE_KEY_SKILL_OVERRIDES, JSON.stringify(overrides));
      return overrides;
    }
  } catch (err) {
    console.warn('[Ecosystem] Failed to read skill overrides:', err);
  }
  return {};
}

export function saveSkillOverride(id: string, override: Partial<SkillItem>): void {
  try {
    const overrides = getSkillOverrides();
    overrides[id] = { ...(overrides[id] || {}), ...override };
    localStorage.setItem(STORAGE_KEY_SKILL_OVERRIDES, JSON.stringify(overrides));
  } catch (err) {
    console.warn('[Ecosystem] Failed to save skill override:', err);
  }
}

import { SKILLS_SH_CATALOG } from '../config/skillsCatalog';

export async function fetchSkills(): Promise<SkillItem[]> {
  let localSkills: SkillItem[] = [];

  try {
    if (isTauri()) {
      const { invoke } = await import('@tauri-apps/api/core');
      const native = await invoke<SkillItem[]>('list_installed_skills').catch(() => null);
      if (native && Array.isArray(native)) {
        localSkills = native;
      }
    } else {
      // In browser dev mode (npm run dev), fetch from Vite dev local-skills endpoint
      const res = await fetch('/__dev/local-skills').catch(() => null);
      if (res && res.ok) {
        const data = await res.json().catch(() => null);
        if (Array.isArray(data)) {
          localSkills = data;
        }
      }
    }
  } catch (err) {
    console.warn('[Ecosystem] Failed to fetch native skills, falling back to local storage / catalog:', err);
  }

  // Load dynamic telemetry updates (from previous live syncs)
  const STORAGE_KEY_TELEMETRY = 'antigravity_ecosystem_telemetry_cache';
  let telemetryCache: Record<string, {
    version?: string | null;
    installs?: number | string;
    stars?: number | string;
    isOfficial?: boolean;
    isVerifiedMaker?: boolean;
    auditStatus?: SkillAuditStatus;
    audits?: SkillAuditEntry[];
  }> = {};
  const cachedTelemetry = localStorage.getItem(STORAGE_KEY_TELEMETRY);
  if (cachedTelemetry) {
    try {
      telemetryCache = JSON.parse(cachedTelemetry);
    } catch {}
  }

  // Load lightweight local state modifications from storage
  const localOverrides = getSkillOverrides();

  // Map and deduplicate:
  // 1. All skills found locally on disk
  const skillMap = new Map<string, SkillItem>();

  for (const local of localSkills) {
    const override = localOverrides[local.id];
    skillMap.set(local.id, {
      ...local,
      isEnabled: isTauri()
        ? local.isEnabled
        : override?.isEnabled !== undefined
          ? override.isEnabled
          : local.isEnabled,
      isInstalled: true,
      isLocal: true,
      sourceType: 'local',
    });
  }

  // 2. Curated Skills.sh marketplace catalog
  const seenSlugs = new Set<string>();
  for (const s of skillMap.values()) {
    if (s.slug) seenSlugs.add(s.slug);
    seenSlugs.add(s.id);
  }

  for (const remote of SKILLS_SH_CATALOG) {
    const dynamicTelemetry = telemetryCache[remote.id] || (remote.slug ? telemetryCache[remote.slug] : undefined);
    const installs = dynamicTelemetry?.installs ?? remote.installs;
    const stars = dynamicTelemetry?.stars ?? remote.stars;
    const isOfficial = dynamicTelemetry?.isOfficial ?? remote.isOfficial;
    const isVerifiedMaker = dynamicTelemetry?.isVerifiedMaker ?? remote.isVerifiedMaker;
    const auditStatus = dynamicTelemetry?.auditStatus ?? remote.auditStatus;
    const hasTelemetryVersion =
      dynamicTelemetry !== undefined &&
      Object.prototype.hasOwnProperty.call(dynamicTelemetry, 'version');
    const version = hasTelemetryVersion
      ? (dynamicTelemetry.version || undefined)
      : (remote.version && remote.version !== '1.0.0' ? remote.version : undefined);
    const audits =
      Array.isArray(dynamicTelemetry?.audits) && dynamicTelemetry.audits.length > 0
        ? dynamicTelemetry.audits
        : remote.audits;

    // If already installed locally (matched by id, name, or slug), preserve installed state
    const matchedLocal =
      skillMap.get(remote.id) ||
      skillMap.get(remote.name) ||
      (remote.slug ? skillMap.get(remote.slug) : undefined);
    if (matchedLocal) {
      if (matchedLocal.id !== remote.id) {
        skillMap.delete(matchedLocal.id);
      }
      skillMap.set(remote.id, {
        ...remote,
        version: matchedLocal.version || version,
        isInstalled: true,
        isEnabled: matchedLocal.isEnabled,
        installs,
        stars,
        isOfficial,
        isVerifiedMaker,
        auditStatus,
        audits,
        owner: remote.owner,
        repo: remote.repo,
        installPath: matchedLocal.installPath || matchedLocal.localPath,
        localPath: matchedLocal.localPath,
        isLocal: true,
      });
    } else {
      const override =
        localOverrides[remote.id] ||
        localOverrides[remote.name] ||
        (remote.slug ? localOverrides[remote.slug] : undefined);
      skillMap.set(remote.id, {
        ...remote,
        version,
        installs,
        stars,
        isOfficial,
        isVerifiedMaker,
        auditStatus,
        audits,
        isInstalled: override?.isInstalled ?? false,
        isEnabled: override?.isEnabled ?? false,
        sourceType: 'skills.sh',
        isLocal: false,
      });
    }
    seenSlugs.add(remote.id);
    if (remote.slug) seenSlugs.add(remote.slug);
  }

  // 3. Dynamically discovered skills from antigravity-hub/skills manifest.json sync
  for (const [id, meta] of Object.entries<any>(telemetryCache)) {
    if (skillMap.has(id) || (meta.slug && seenSlugs.has(meta.slug))) continue;
    const parts = id.split('/');
    const owner = parts[0] || '';
    const repo = parts[1] || '';
    const slug = meta.slug || parts[2] || id;
    const override = localOverrides[id] || localOverrides[slug];
    skillMap.set(id, {
      id,
      slug,
      name: meta.name || slug,
      title: meta.title || slug,
      description: meta.description || `Upstream skill from ${owner}/${repo}`,
      category: meta.category || 'coding',
      author: meta.author || owner || 'Community',
      version: meta.version || undefined,
      owner: owner || undefined,
      repo: owner && repo ? `${owner}/${repo}` : undefined,
      repository: owner && repo ? `https://github.com/${owner}/${repo}` : undefined,
      remoteUrl: `https://skills.sh/${id}`,
      installs: meta.installs,
      stars: meta.stars,
      isOfficial: meta.isOfficial ?? false,
      isVerifiedMaker: meta.isVerifiedMaker ?? false,
      auditStatus: meta.auditStatus ?? 'unverified',
      audits: Array.isArray(meta.audits) ? meta.audits : undefined,
      isInstalled: override?.isInstalled ?? false,
      isEnabled: override?.isEnabled ?? false,
      sourceType: 'skills.sh',
      isLocal: false,
      tags: [meta.category || 'coding', owner].filter(Boolean),
    });
  }

  return Array.from(skillMap.values());
}

/**
 * Lazy fetcher for localized markdown documentation.
 * First checks local storage cache; if missing, pulls from jsDelivr / GitHub Raw CDN.
 */
export async function fetchSkillDoc(slug: string, lang: 'fa' | 'en'): Promise<string | null> {
  const cacheKey = `antigravity_doc_${slug}_${lang}`;
  const cached = localStorage.getItem(cacheKey);
  if (cached) {
    return cached;
  }

  const urls = [
    `https://cdn.jsdelivr.net/gh/antigravity-hub/skills@main/docs/${slug}/doc.${lang}.md`,
    `https://raw.githubusercontent.com/antigravity-hub/skills/main/docs/${slug}/doc.${lang}.md`,
  ];

  for (const url of urls) {
    try {
      const res = await fetch(url);
      if (res.ok) {
        const text = await res.text();
        if (text && text.trim().length > 0) {
          localStorage.setItem(cacheKey, text);
          return text;
        }
      }
    } catch {
      // Try next CDN fallback
    }
  }

  return null;
}

/**
 * Live Telemetry Sync Service:
 * Single-batch, lightweight sync from antigravity-hub/skills CDN with progressive streaming hydration.
 */
export async function syncMarketplaceTelemetry(
  onChunk?: (chunk: Partial<SkillItem>[]) => void
): Promise<{ updatedCount: number; lastSyncedAt: number }> {
  const manifestUrls = [
    'https://cdn.jsdelivr.net/gh/antigravity-hub/skills@main/manifest.json',
    'https://raw.githubusercontent.com/antigravity-hub/skills/main/manifest.json',
  ];

  let manifestData: any = null;

  for (const url of manifestUrls) {
    try {
      const res = await fetch(url);
      if (res.ok) {
        manifestData = await res.json();
        if (manifestData && manifestData.skills) break;
      }
    } catch {}
  }

  if (!manifestData || !manifestData.skills) {
    throw new Error('Failed to reach telemetry CDN');
  }

  const STORAGE_KEY_TELEMETRY = 'antigravity_ecosystem_telemetry_cache';
  const telemetryEntries: Record<string, any> = {};
  const allUpdates: Partial<SkillItem>[] = [];

  const compactAuditsForCache = (rawAudits: unknown): SkillAuditEntry[] | undefined => {
    if (!Array.isArray(rawAudits) || rawAudits.length === 0) return undefined;
    const validAudits = rawAudits as SkillAuditEntry[];
    if (validAudits.every((a) => !a || a.status === 'unverified')) return undefined;
    return validAudits.map((a) => ({
      provider: a.provider,
      status: a.status,
      riskLevel: a.riskLevel,
      summary: a.status === 'unverified' ? '' : (a.summary || '').slice(0, 160),
      auditedAt: a.status === 'unverified' ? '' : a.auditedAt || '',
    }));
  };

  for (const [id, skillMeta] of Object.entries<any>(manifestData.skills)) {
    const parts = id.split('/');
    const owner = parts[0] || '';
    const repo = parts[1] || '';
    const slug = skillMeta.slug || parts[2] || id;
    const audits =
      Array.isArray(skillMeta.audits) && skillMeta.audits.length > 0 ? skillMeta.audits : undefined;
    const updateItem: Partial<SkillItem> = {
      id,
      slug,
      name: skillMeta.name || slug,
      title: skillMeta.title || slug,
      description: skillMeta.description,
      category: skillMeta.category || 'coding',
      author: skillMeta.author || owner || 'Community',
      version: skillMeta.version || undefined,
      owner: owner || undefined,
      repo: owner && repo ? `${owner}/${repo}` : undefined,
      repository: owner && repo ? `https://github.com/${owner}/${repo}` : undefined,
      remoteUrl: `https://skills.sh/${id}`,
      installs: skillMeta.installs,
      stars: skillMeta.stars,
      isOfficial: skillMeta.isOfficial,
      isVerifiedMaker: skillMeta.isVerifiedMaker,
      auditStatus: skillMeta.auditStatus,
      audits,
    };
    allUpdates.push(updateItem);
    telemetryEntries[id] = {
      slug,
      name: updateItem.name,
      title: updateItem.title,
      description: updateItem.description,
      category: updateItem.category,
      author: updateItem.author,
      version: skillMeta.version ?? null,
      installs: skillMeta.installs,
      stars: skillMeta.stars,
      isOfficial: skillMeta.isOfficial,
      isVerifiedMaker: skillMeta.isVerifiedMaker,
      auditStatus: skillMeta.auditStatus,
      audits: compactAuditsForCache(audits),
    };
  }

  // Save to persistent telemetry storage (guard against Chromium/WebView2 quota errors)
  const now = Date.now();
  try {
    localStorage.setItem(STORAGE_KEY_TELEMETRY, JSON.stringify(telemetryEntries));
    localStorage.setItem('antigravity_last_telemetry_sync', String(now));
  } catch (err) {
    console.warn('[ecosystemService] Failed to persist telemetry cache (quota exceeded?):', err);
  }

  // Stream in progressive chunks of 20 items for fluid UX
  const chunkSize = 20;
  for (let i = 0; i < allUpdates.length; i += chunkSize) {
    const chunk = allUpdates.slice(i, i + chunkSize);
    if (onChunk) {
      onChunk(chunk);
      // Brief yield to browser event loop to allow progressive CSS transitions
      await new Promise((resolve) => setTimeout(resolve, 35));
    }
  }

  return { updatedCount: allUpdates.length, lastSyncedAt: now };
}

export async function readSkillContent(skillId: string, isLocal?: boolean): Promise<string> {
  if (isTauri()) {
    try {
      const { invoke } = await import('@tauri-apps/api/core');
      const content = await invoke<string>('read_skill_content', { skillId, isLocal: isLocal ?? true });
      if (content) return content;
    } catch (err) {
      console.warn('[Ecosystem] Tauri read_skill_content fallback:', err);
    }
  } else {
    try {
      const res = await fetch(`/__dev/read-skill?id=${encodeURIComponent(skillId)}`).catch(() => null);
      if (res && res.ok) {
        const text = await res.text().catch(() => '');
        if (text) return text;
      }
    } catch {}
  }
  return '';
}

export async function saveSkillsToStorage(skills: SkillItem[]): Promise<void> {
  // Lightweight persistence: only persist user overrides (installed/toggled skills), NEVER the 7.6MB catalog!
  try {
    const overrides = getSkillOverrides();
    for (const s of skills) {
      if (s.isInstalled || s.isEnabled !== undefined) {
        overrides[s.id] = {
          isInstalled: s.isInstalled,
          isEnabled: s.isEnabled,
          installPath: s.installPath || s.localPath,
        };
      }
    }
    localStorage.setItem(STORAGE_KEY_SKILL_OVERRIDES, JSON.stringify(overrides));
  } catch (err) {
    console.warn('[Ecosystem] Failed to save skills override storage:', err);
  }
}

export async function installSkill(skill: SkillItem): Promise<SkillItem> {
  // Resolve canonical upstream manifest and telemetry
  const manifest = resolveSkillManifest(skill);

  // Ensure content is populated from rich documentation if available
  const content =
    skill.content ||
    skill.docsMarkdown?.en ||
    (skill as any).documentation?.en ||
    undefined;

  const skillPayload: SkillItem = {
    ...skill,
    ...manifest,
    content,
  };

  let installPath: string | undefined;

  if (isTauri()) {
    const { invoke } = await import('@tauri-apps/api/core');
    try {
      installPath = await invoke<string>('install_skill', { skill: skillPayload });
    } catch (err) {
      console.error('[Ecosystem] Tauri install_skill invoke failed:', err);
      throw err;
    }
  } else {
    // In browser dev mode (npm run dev), persist directly to filesystem via Vite dev server endpoint
    try {
      const res = await fetch('/__dev/install-skill', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(skillPayload),
      });
      if (res.ok) {
        const data = await res.json();
        installPath = data.path;
      }
    } catch (err) {
      console.warn('[Ecosystem] Dev install_skill fallback failed:', err);
    }
  }

  // Persist lightweight local override (takes < 150 bytes in localStorage)
  const overrideData = {
    isInstalled: true,
    isEnabled: true,
    isLocal: true,
    installPath: installPath || skill.installPath,
  };

  saveSkillOverride(skill.id, overrideData);
  if (skill.name && skill.name !== skill.id) {
    saveSkillOverride(skill.name, overrideData);
  }
  if (skill.slug && skill.slug !== skill.id && skill.slug !== skill.name) {
    saveSkillOverride(skill.slug, overrideData);
  }

  const updatedSkill: SkillItem = {
    ...skill,
    ...overrideData,
  };

  return updatedSkill;
}

export async function uninstallSkill(skillId: string): Promise<void> {
  if (isTauri()) {
    const { invoke } = await import('@tauri-apps/api/core');
    try {
      await invoke('uninstall_skill', { skillId });
    } catch (err) {
      console.error('[Ecosystem] Tauri uninstall_skill failed:', err);
      throw err;
    }
  } else {
    // In browser dev mode, remove from filesystem via Vite dev server endpoint
    try {
      await fetch('/__dev/uninstall-skill', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ skillId }),
      });
    } catch (err) {
      console.warn('[Ecosystem] Dev uninstall_skill fallback failed:', err);
    }
  }

  // Persist lightweight uninstalled status
  saveSkillOverride(skillId, { isInstalled: false, isEnabled: false });
}

export async function toggleSkill(skillId: string, enabled: boolean): Promise<void> {
  if (isTauri()) {
    const { invoke } = await import('@tauri-apps/api/core');
    try {
      await invoke('toggle_skill_status', { skillId, enabled });
    } catch (err) {
      console.warn('[Ecosystem] Tauri toggle_skill_status fallback:', err);
    }
  } else {
    // In browser dev mode, toggle directory state via Vite dev server endpoint
    try {
      await fetch('/__dev/toggle-skill', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ skillId, enabled }),
      });
    } catch (err) {
      console.warn('[Ecosystem] Dev toggle_skill fallback failed:', err);
    }
  }

  saveSkillOverride(skillId, { isEnabled: enabled });
}

export async function fetchMcpServers(): Promise<McpServerItem[]> {
  if (isTauri()) {
    const { invoke } = await import('@tauri-apps/api/core');
    return await invoke<McpServerItem[]>('list_mcp_servers');
  }

  const cached = localStorage.getItem(STORAGE_KEY_MCP);
  if (cached) {
    try {
      return JSON.parse(cached);
    } catch {}
  }
  return [];
}

export async function saveMcpServersToStorage(servers: McpServerItem[]): Promise<void> {
  localStorage.setItem(STORAGE_KEY_MCP, JSON.stringify(servers));
}

export async function saveMcpServer(server: McpServerItem): Promise<McpServerItem> {
  if (isTauri()) {
    const { invoke } = await import('@tauri-apps/api/core');
    return await invoke<McpServerItem>('save_mcp_server', { server });
  }
  const servers = await fetchMcpServers();
  const existingIdx = servers.findIndex((s) => s.id === server.id);
  const nextServers =
    existingIdx >= 0
      ? servers.map((s, i) => (i === existingIdx ? server : s))
      : [server, ...servers];
  await saveMcpServersToStorage(nextServers);
  return server;
}

export async function deleteMcpServer(serverId: string): Promise<void> {
  if (isTauri()) {
    const { invoke } = await import('@tauri-apps/api/core');
    await invoke('delete_mcp_server', { serverId });
    return;
  }
  const servers = await fetchMcpServers();
  const nextServers = servers.filter((s) => s.id !== serverId);
  await saveMcpServersToStorage(nextServers);
}

export async function toggleMcpServer(serverId: string, enabled: boolean): Promise<void> {
  if (isTauri()) {
    const { invoke } = await import('@tauri-apps/api/core');
    await invoke('toggle_mcp_server', { serverId, enabled });
    return;
  }
  const servers = await fetchMcpServers();
  const nextServers = servers.map((s) => (s.id === serverId ? { ...s, isEnabled: enabled } : s));
  await saveMcpServersToStorage(nextServers);
}

export async function testMcpServer(
  serverId: string
): Promise<{ success: boolean; latencyMs: number; message: string; status: 'connected' | 'error' | 'needs_config' }> {
  if (isTauri()) {
    try {
      const { invoke } = await import('@tauri-apps/api/core');
      const res = await invoke<{ success: boolean; latency_ms: number; message: string }>('test_mcp_server_connection', { serverId });
      return {
        success: res.success,
        latencyMs: res.latency_ms,
        message: res.message,
        status: res.success ? 'connected' : 'error',
      };
    } catch (err: any) {
      return {
        success: false,
        latencyMs: 0,
        message: String(err?.message || err || 'MCP connection probe failed'),
        status: 'error',
      };
    }
  }

  return {
    success: false,
    latencyMs: 0,
    message: 'Live MCP health probes require the Tauri desktop runtime.',
    status: 'error',
  };
}

export async function fetchRules(workspacePath?: string): Promise<RuleItem[]> {
  if (isTauri()) {
    const { invoke } = await import('@tauri-apps/api/core');
    return await invoke<RuleItem[]>('list_agent_rules', {
      workspacePath: workspacePath || null,
    });
  }

  const cached = localStorage.getItem(STORAGE_KEY_RULES);
  if (cached) {
    try {
      return JSON.parse(cached);
    } catch {}
  }
  return [];
}

export async function saveRulesToStorage(rules: RuleItem[]): Promise<void> {
  localStorage.setItem(STORAGE_KEY_RULES, JSON.stringify(rules));
}

export async function saveRule(rule: RuleItem, workspacePath?: string): Promise<RuleItem> {
  if (isTauri()) {
    const { invoke } = await import('@tauri-apps/api/core');
    return await invoke<RuleItem>('save_agent_rule', {
      rule,
      workspacePath: workspacePath || null,
    });
  }
  const rules = await fetchRules();
  const existingIdx = rules.findIndex((r) => r.id === rule.id);
  const nextRules =
    existingIdx >= 0
      ? rules.map((r, i) => (i === existingIdx ? rule : r))
      : [rule, ...rules];
  await saveRulesToStorage(nextRules);
  return rule;
}

export async function toggleRule(rulePathOrId: string, enabled: boolean): Promise<void> {
  if (isTauri()) {
    const { invoke } = await import('@tauri-apps/api/core');
    await invoke('toggle_agent_rule', { path: rulePathOrId, enabled });
    return;
  }
  const rules = await fetchRules();
  const nextRules = rules.map((r) =>
    r.id === rulePathOrId || r.path === rulePathOrId ? { ...r, isEnabled: enabled } : r
  );
  await saveRulesToStorage(nextRules);
}

export async function deleteRule(rulePathOrId: string): Promise<void> {
  if (isTauri()) {
    const { invoke } = await import('@tauri-apps/api/core');
    await invoke('delete_agent_rule', { path: rulePathOrId });
    return;
  }
  const rules = await fetchRules();
  const nextRules = rules.filter((r) => r.id !== rulePathOrId && r.path !== rulePathOrId);
  await saveRulesToStorage(nextRules);
}

export async function fetchWorkspaceExclusions(): Promise<WorkspaceExclusion[]> {
  const cached = localStorage.getItem(STORAGE_KEY_EXCLUSIONS);
  if (cached) {
    try {
      return JSON.parse(cached);
    } catch {}
  }
  return [];
}

export async function saveWorkspaceExclusion(exclusion: WorkspaceExclusion): Promise<void> {
  const list = await fetchWorkspaceExclusions();
  const filtered = list.filter(
    (e) => !(e.entityType === exclusion.entityType && e.entityId === exclusion.entityId && e.workspacePath === exclusion.workspacePath)
  );
  if (exclusion.disabled) {
    filtered.push(exclusion);
  }
  localStorage.setItem(STORAGE_KEY_EXCLUSIONS, JSON.stringify(filtered));
}
