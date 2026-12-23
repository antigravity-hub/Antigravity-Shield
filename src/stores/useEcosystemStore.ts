/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
import { create } from 'zustand';
import {
  EcosystemEntityType,
  SkillCategory,
  SkillItem,
  McpServerItem,
  RuleItem,
  AgentPlatformId,
  SkillTopicId,
  SecurityAuditFilter,
} from '../types/ecosystem';
import * as ecosystemService from '../services/ecosystemService';
import { SKILLS_SH_CATALOG } from '../config/skillsCatalog';
import { showToast } from '../components/common/ToastContainer';
import i18n from '../i18n';

interface EcosystemState {
  activeTab: EcosystemEntityType;
  skills: SkillItem[];
  mcpServers: McpServerItem[];
  rules: RuleItem[];
  loading: boolean;
  searchQuery: string;
  selectedCategory: SkillCategory;
  skillSource: 'all' | 'local' | 'skills_sh';
  installingId: string | null;
  installErrors: Record<string, string>;
  testingMcpId: string | null;
  isTestingAllMcp: boolean;

  // Advanced Multi-Dimensional Filters
  selectedAgent: AgentPlatformId;
  selectedTopic: SkillTopicId;
  verifiedOnly: boolean;
  auditFilter: SecurityAuditFilter;
  selectedAuditFilters: string[];

  // Live Telemetry Sync State (Progressive Streaming Hydration)
  isSyncingTelemetry: boolean;
  lastTelemetrySyncAt: number | null;
  reorderRequired: boolean;

  // Setters
  setActiveTab: (tab: EcosystemEntityType) => void;
  setSearchQuery: (query: string) => void;
  setSelectedCategory: (category: SkillCategory) => void;
  setSkillSource: (source: 'all' | 'local' | 'skills_sh') => void;
  setSelectedAgent: (agent: AgentPlatformId) => void;
  setSelectedTopic: (topic: SkillTopicId) => void;
  setVerifiedOnly: (verified: boolean) => void;
  setAuditFilter: (filter: SecurityAuditFilter) => void;
  setSelectedAuditFilters: (filters: string[]) => void;
  clearInstallError: (skillId: string) => void;

  // Actions
  loadAll: () => Promise<void>;
  syncTelemetry: () => Promise<boolean>;
  applyReorder: () => void;
  installSkill: (skill: SkillItem) => Promise<boolean>;
  uninstallSkill: (skillId: string) => Promise<boolean>;
  toggleSkill: (skillId: string, enabled: boolean) => Promise<void>;
  saveMcpServer: (server: McpServerItem) => Promise<boolean>;
  deleteMcpServer: (serverId: string) => Promise<boolean>;
  toggleMcpServer: (serverId: string, enabled: boolean) => Promise<void>;
  testMcpServer: (serverId: string) => Promise<{ success: boolean; latencyMs: number; message: string }>;
  testAllMcpServers: () => Promise<void>;
  saveRule: (rule: RuleItem) => Promise<boolean>;
  toggleRule: (ruleId: string, enabled: boolean) => Promise<void>;
  deleteRule: (ruleId: string) => Promise<boolean>;
}

export const useEcosystemStore = create<EcosystemState>((set) => ({
  activeTab: 'skills',
  skills: SKILLS_SH_CATALOG,
  mcpServers: [],
  rules: [],
  loading: false,
  searchQuery: '',
  selectedCategory: 'all',
  skillSource: 'all',
  installingId: null,
  installErrors: {},
  testingMcpId: null,
  isTestingAllMcp: false,

  selectedAgent: 'all',
  selectedTopic: 'all',
  verifiedOnly: false,
  auditFilter: 'all',
  selectedAuditFilters: [],

  isSyncingTelemetry: false,
  lastTelemetrySyncAt: (() => {
    const stored = localStorage.getItem('antigravity_last_telemetry_sync');
    return stored ? Number(stored) : null;
  })(),
  reorderRequired: false,

  setActiveTab: (tab) => set({ activeTab: tab }),
  setSearchQuery: (query) => set({ searchQuery: query }),
  setSelectedCategory: (category) => set({ selectedCategory: category }),
  setSkillSource: (source) => set({ skillSource: source }),
  setSelectedAgent: (agent) => set({ selectedAgent: agent }),
  setSelectedTopic: (topic) => set({ selectedTopic: topic }),
  setVerifiedOnly: (verified) => set({ verifiedOnly: verified }),
  setAuditFilter: (filter) => set({ auditFilter: filter }),
  setSelectedAuditFilters: (filters) => set({ selectedAuditFilters: filters }),
  clearInstallError: (skillId) =>
    set((state) => {
      const next = { ...state.installErrors };
      delete next[skillId];
      return { installErrors: next };
    }),

  loadAll: async () => {
    set({ loading: true });
    try {
      const [skills, mcpServers, rules] = await Promise.all([
        ecosystemService.fetchSkills(),
        ecosystemService.fetchMcpServers(),
        ecosystemService.fetchRules(),
      ]);
      set({ skills, mcpServers, rules, loading: false });
    } catch (err) {
      console.error('[useEcosystemStore] Failed to load ecosystem:', err);
      set({ loading: false });
    }
  },

  syncTelemetry: async () => {
    set({ isSyncingTelemetry: true });
    try {
      const res = await ecosystemService.syncMarketplaceTelemetry((chunk) => {
        set((state) => {
          const chunkMap = new Map(chunk.map((item) => [item.id, item]));
          const existingIds = new Set<string>();
          const updatedSkills = state.skills.map((s) => {
            existingIds.add(s.id);
            if (s.slug) existingIds.add(s.slug);
            const update = chunkMap.get(s.id) || (s.slug ? chunkMap.get(s.slug) : undefined);
            if (!update) return s;
            return {
              ...s,
              installs: update.installs ?? s.installs,
              stars: update.stars ?? s.stars,
              isOfficial: update.isOfficial ?? s.isOfficial,
              isVerifiedMaker: update.isVerifiedMaker ?? s.isVerifiedMaker,
              auditStatus: update.auditStatus ?? s.auditStatus,
              audits:
                Array.isArray(update.audits) && update.audits.length > 0 ? update.audits : s.audits,
            };
          });

          const newSkills: SkillItem[] = [];
          for (const item of chunk) {
            if (!item.id || existingIds.has(item.id) || (item.slug && existingIds.has(item.slug))) {
              continue;
            }
            newSkills.push({
              id: item.id,
              slug: item.slug,
              name: item.name || item.slug || item.id,
              title: item.title || item.name || item.id,
              description: item.description || `Upstream skill from ${item.repo || item.author || 'skills.sh'}`,
              category: (item.category as SkillCategory) || 'coding',
              author: item.author || 'Community',
              version: item.version || '1.0.0',
              owner: item.owner,
              repo: item.repo,
              repository: item.repository,
              remoteUrl: item.remoteUrl,
              installs: item.installs,
              stars: item.stars,
              isOfficial: item.isOfficial ?? false,
              isVerifiedMaker: item.isVerifiedMaker ?? false,
              auditStatus: item.auditStatus ?? 'unverified',
              audits: item.audits,
              isInstalled: false,
              isEnabled: false,
              sourceType: 'skills.sh',
              isLocal: false,
              tags: [item.category || 'coding', item.owner || ''].filter(Boolean),
            });
          }

          return {
            skills: newSkills.length > 0 ? [...updatedSkills, ...newSkills] : updatedSkills,
            reorderRequired: true,
          };
        });
      });
      set({ isSyncingTelemetry: false, lastTelemetrySyncAt: res.lastSyncedAt });
      return true;
    } catch (err) {
      console.warn('[useEcosystemStore] Telemetry sync failed:', err);
      set({ isSyncingTelemetry: false });
      return false;
    }
  },

  applyReorder: () => {
    set((state) => ({ skills: [...state.skills], reorderRequired: false }));
  },

  installSkill: async (skill) => {
    set((state) => {
      const next = { ...state.installErrors };
      delete next[skill.id];
      if (skill.slug) delete next[skill.slug];
      if (skill.name) delete next[skill.name];
      return { installingId: skill.id, installErrors: next };
    });
    try {
      const updated = await ecosystemService.installSkill(skill);
      set((state) => ({
        skills: state.skills.map((s) =>
          s.id === skill.id || s.name === skill.name || (s.slug && s.slug === skill.slug)
            ? { ...s, ...updated, isInstalled: true, isEnabled: true }
            : s
        ),
        installingId: null,
      }));

      // Background consistency sync: ensure local disk scanner and metrics stay 100% in sync
      ecosystemService.fetchSkills().then((fresh) => {
        set({ skills: fresh });
      }).catch(() => {});

      const label = skill.title || skill.name || 'Skill';
      const isFa = i18n.language?.startsWith('fa');
      showToast(
        isFa ? `مهارت "${label}" با موفقیت نصب شد.` : `Skill "${label}" installed successfully.`,
        'success'
      );
      return true;
    } catch (err) {
      console.error('[useEcosystemStore] Install skill failed:', err);
      const errMsg = String(err instanceof Error ? err.message : err);
      set((state) => ({
        installingId: null,
        installErrors: { ...state.installErrors, [skill.id]: errMsg },
      }));
      const isFa = i18n.language?.startsWith('fa');
      showToast(
        isFa ? `خطا در نصب مهارت: ${errMsg}` : `Failed to install skill: ${errMsg}`,
        'error'
      );
      return false;
    }
  },

  uninstallSkill: async (skillId) => {
    set({ installingId: skillId });
    try {
      await ecosystemService.uninstallSkill(skillId);
      set((state) => ({
        skills: state.skills.map((s) =>
          s.id === skillId || s.name === skillId || (s.slug && s.slug === skillId)
            ? { ...s, isInstalled: false, isEnabled: false }
            : s
        ),
        installingId: null,
      }));

      // Background consistency sync
      ecosystemService.fetchSkills().then((fresh) => {
        set({ skills: fresh });
      }).catch(() => {});

      const isFa = i18n.language?.startsWith('fa');
      showToast(
        isFa ? 'مهارت با موفقیت حذف شد.' : 'Skill uninstalled successfully.',
        'info'
      );
      return true;
    } catch (err) {
      console.error('[useEcosystemStore] Uninstall skill failed:', err);
      set({ installingId: null });
      const isFa = i18n.language?.startsWith('fa');
      showToast(
        isFa ? `خطا در حذف مهارت: ${String(err)}` : `Failed to uninstall skill: ${String(err)}`,
        'error'
      );
      return false;
    }
  },

  toggleSkill: async (skillId, enabled) => {
    await ecosystemService.toggleSkill(skillId, enabled);
    set((state) => ({
      skills: state.skills.map((s) => (s.id === skillId ? { ...s, isEnabled: enabled } : s)),
    }));
  },

  saveMcpServer: async (server) => {
    try {
      const saved = await ecosystemService.saveMcpServer(server);
      set((state) => {
        const existingIdx = state.mcpServers.findIndex((s) => s.id === server.id);
        if (existingIdx >= 0) {
          const next = [...state.mcpServers];
          next[existingIdx] = saved;
          return { mcpServers: next };
        }
        return { mcpServers: [saved, ...state.mcpServers] };
      });
      return true;
    } catch (err) {
      console.error('[useEcosystemStore] Save MCP server failed:', err);
      return false;
    }
  },

  deleteMcpServer: async (serverId) => {
    try {
      await ecosystemService.deleteMcpServer(serverId);
      set((state) => ({
        mcpServers: state.mcpServers.filter((s) => s.id !== serverId),
      }));
      return true;
    } catch (err) {
      console.error('[useEcosystemStore] Delete MCP server failed:', err);
      return false;
    }
  },

  toggleMcpServer: async (serverId, enabled) => {
    await ecosystemService.toggleMcpServer(serverId, enabled);
    set((state) => ({
      mcpServers: state.mcpServers.map((s) =>
        s.id === serverId
          ? { ...s, isEnabled: enabled, status: enabled ? 'connected' : 'disconnected' }
          : s
      ),
    }));
  },

  testMcpServer: async (serverId) => {
    set({ testingMcpId: serverId });
    try {
      const res = await ecosystemService.testMcpServer(serverId);
      set((state) => ({
        mcpServers: state.mcpServers.map((s) =>
          s.id === serverId
            ? {
                ...s,
                status: res.status,
                lastPingMs: res.latencyMs,
                lastChecked: Date.now(),
                errorMessage: res.success ? undefined : res.message,
              }
            : s
        ),
        testingMcpId: null,
      }));
      return res;
    } catch (err: any) {
      set((state) => ({
        mcpServers: state.mcpServers.map((s) =>
          s.id === serverId ? { ...s, status: 'error', errorMessage: String(err?.message || err), lastChecked: Date.now() } : s
        ),
        testingMcpId: null,
      }));
      return { success: false, latencyMs: 0, message: String(err) };
    }
  },

  testAllMcpServers: async () => {
    set({ isTestingAllMcp: true });
    const { mcpServers } = useEcosystemStore.getState();
    const updatedServers = [...mcpServers];

    for (let i = 0; i < updatedServers.length; i++) {
      const server = updatedServers[i];
      set({ testingMcpId: server.id });
      try {
        const res = await ecosystemService.testMcpServer(server.id);
        updatedServers[i] = {
          ...server,
          status: res.status,
          lastPingMs: res.latencyMs,
          lastChecked: Date.now(),
          errorMessage: res.success ? undefined : res.message,
        };
      } catch (err: any) {
        updatedServers[i] = {
          ...server,
          status: 'error',
          lastChecked: Date.now(),
          errorMessage: String(err?.message || err),
        };
      }
      set({ mcpServers: [...updatedServers] });
    }

    set({ isTestingAllMcp: false, testingMcpId: null });
  },

  saveRule: async (rule) => {
    try {
      const saved = await ecosystemService.saveRule(rule);
      set((state) => {
        const existingIdx = state.rules.findIndex((r) => r.id === rule.id);
        if (existingIdx >= 0) {
          const next = [...state.rules];
          next[existingIdx] = saved;
          return { rules: next };
        }
        return { rules: [saved, ...state.rules] };
      });
      return true;
    } catch (err) {
      console.error('[useEcosystemStore] Save Rule failed:', err);
      return false;
    }
  },

  toggleRule: async (ruleId, enabled) => {
    const target = useEcosystemStore.getState().rules.find((r) => r.id === ruleId);
    const key = target ? target.path : ruleId;
    await ecosystemService.toggleRule(key, enabled);
    set((state) => ({
      rules: state.rules.map((r) => {
        if (r.id !== ruleId) return r;
        const basePath = r.path.replace(/\.disabled$/, '');
        return {
          ...r,
          isEnabled: enabled,
          path: enabled ? basePath : `${basePath}.disabled`,
        };
      }),
    }));
  },

  deleteRule: async (ruleId) => {
    try {
      const target = useEcosystemStore.getState().rules.find((r) => r.id === ruleId);
      const key = target ? target.path : ruleId;
      await ecosystemService.deleteRule(key);
      set((state) => ({
        rules: state.rules.filter((r) => r.id !== ruleId),
      }));
      return true;
    } catch (err) {
      console.error('[useEcosystemStore] Delete Rule failed:', err);
      showToast(String(err), 'error');
      return false;
    }
  },
}));
