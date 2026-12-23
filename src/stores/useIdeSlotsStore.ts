/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
import { create } from 'zustand';
import { invoke } from '@tauri-apps/api/core';
import { showToast } from '../components/common/ToastContainer';

export interface IdeSlotInfo {
    slot_id: string;
    account_id: string;
    email: string;
    project_path?: string | null;
    project_name?: string | null;
    keyring_slot: string;
    is_running: boolean;
    pid?: number | null;
    memory_mb: number;
    updated_at: number;
}

export interface ProjectAccountTouch {
    email: string;
    last_seen_ts: number;
    ide_env: string;
}

export interface ProjectConversationItem {
    project_name: string;
    workspace_path: string;
    conversation_count: number;
    total_steps: number;
    latest_title: string;
    last_activity_ts: number;
    accounts: ProjectAccountTouch[];
    sources?: string[];
}

interface ProjectActivitySummary {
    total_projects: number;
    projects: ProjectConversationItem[];
}

export interface ReauthPromptState {
    accountId: string;
    email: string;
    projectPath?: string;
    slotId?: string | null;
    reason: string;
}

export function parseReauthError(
    err: unknown,
    projectPath?: string,
    slotId?: string | null
): ReauthPromptState | null {
    const raw = String(err);
    const idx = raw.indexOf('NEEDS_REAUTH_SCOPE:');
    if (idx === -1) return null;
    const parts = raw.slice(idx + 'NEEDS_REAUTH_SCOPE:'.length).split(':');
    const accountId = parts[0] || '';
    const email = parts[1] || '';
    const reason = parts.slice(2).join(':') || 'OAuth token requires re-authentication';
    if (!email) return null;
    return { accountId, email, projectPath, slotId, reason };
}

interface IdeSlotsState {
    slots: IdeSlotInfo[];
    projects: ProjectConversationItem[];
    loadingSlots: boolean;
    loadingProjects: boolean;
    lastProjectsFetch: number;
    reauthRequired: ReauthPromptState | null;
    setReauthRequired: (prompt: ReauthPromptState | null) => void;
    clearReauthRequired: () => void;
    fetchSlots: () => Promise<IdeSlotInfo[]>;
    fetchProjects: (hours?: number | null, force?: boolean) => Promise<ProjectConversationItem[]>;
    launchSlot: (accountId: string, projectPath: string, slotId?: string | null) => Promise<IdeSlotInfo | null>;
    switchSlotAccount: (slotId: string, accountId: string) => Promise<IdeSlotInfo | null>;
    closeSlot: (slotId: string) => Promise<void>;
    getRecentProjectsForAccount: (
        email: string,
        target?: 'platform' | 'ide' | 'agy',
        limit?: number
    ) => ProjectConversationItem[];
}

export const useIdeSlotsStore = create<IdeSlotsState>((set, get) => ({
    slots: [],
    projects: [],
    loadingSlots: false,
    loadingProjects: false,
    lastProjectsFetch: 0,
    reauthRequired: null,
    setReauthRequired: (prompt) => set({ reauthRequired: prompt }),
    clearReauthRequired: () => set({ reauthRequired: null }),

    fetchSlots: async () => {
        set({ loadingSlots: true });
        try {
            const slots = await invoke<IdeSlotInfo[]>('get_active_ide_slots');
            set({ slots: Array.isArray(slots) ? slots : [] });
            return slots;
        } catch {
            return get().slots;
        } finally {
            set({ loadingSlots: false });
        }
    },

    fetchProjects: async (hours = 168, force = false) => {
        const now = Date.now();
        if (!force && get().projects.length > 0 && now - get().lastProjectsFetch < 30_000) {
            return get().projects;
        }
        set({ loadingProjects: true });
        try {
            const res = await invoke<ProjectActivitySummary>('get_project_conversation_activity', {
                hours,
                limit: null,
            });
            const list = Array.isArray(res?.projects) ? res.projects : [];
            set({ projects: list, lastProjectsFetch: Date.now() });
            return list;
        } catch {
            return get().projects;
        } finally {
            set({ loadingProjects: false });
        }
    },

    launchSlot: async (accountId, projectPath, slotId = null) => {
        try {
            const info = await invoke<IdeSlotInfo>('launch_isolated_ide_slot', {
                accountId,
                slotId,
                projectPath,
            });
            set((state) => ({
                slots: [
                    ...state.slots.filter((s) => s.slot_id !== info.slot_id),
                    info,
                ],
            }));
            setTimeout(() => {
                void get().fetchSlots();
            }, 1500);
            showToast(`Launched ${info.slot_id} (${info.email})`, 'success');
            return info;
        } catch (err) {
            const reauth = parseReauthError(err, projectPath, slotId);
            if (reauth) {
                set({ reauthRequired: reauth });
                return null;
            }
            showToast(String(err), 'error');
            return null;
        }
    },

    switchSlotAccount: async (slotId, accountId) => {
        try {
            const info = await invoke<IdeSlotInfo>('switch_ide_slot_account', {
                slotId,
                accountId,
            });
            await get().fetchSlots();
            showToast(
                `Switched ${info.slot_id}${info.project_name ? ` (${info.project_name})` : ''} → ${info.email}`,
                'success'
            );
            return info;
        } catch (err) {
            const reauth = parseReauthError(err, undefined, slotId);
            if (reauth) {
                set({ reauthRequired: reauth });
                return null;
            }
            showToast(String(err), 'error');
            return null;
        }
    },

    closeSlot: async (slotId) => {
        try {
            await invoke<number>('close_ide_slot', { slotId });
            await get().fetchSlots();
            showToast(`Closed ${slotId}`, 'info');
        } catch (err) {
            showToast(String(err), 'error');
        }
    },

    getRecentProjectsForAccount: (email, target, limit = 5) => {
        const lowEmail = email.toLowerCase();
        const projects = get().projects;
        const matched = projects.filter((p) => {
            const accTouch = p.accounts.find((a) => a.email.toLowerCase() === lowEmail);
            if (!accTouch) {
                return false;
            }
            if (!target) return true;
            const env = accTouch.ide_env.toLowerCase();
            const sources = p.sources || [];
            if (target === 'platform') {
                return sources.includes('platform') || env.includes('platform');
            }
            if (target === 'agy') {
                return sources.includes('cli') || env.includes('agy') || env.includes('cli');
            }
            // 'ide'
            return sources.includes('ide') || env.includes('ide') || (!env.includes('platform') && !env.includes('agy'));
        });
        return matched.slice(0, limit);
    },
}));
