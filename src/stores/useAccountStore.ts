/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
import { create } from 'zustand';
import { Account } from '../types/account';
import * as accountService from '../services/accountService';
import { useIdeSlotsStore, parseReauthError } from './useIdeSlotsStore';

interface AccountState {
    accounts: Account[];
    currentAccount: Account | null;
    currentTargetIde: string | null;
    activeTargetAccounts: {
        platform: string | null;
        ide: string | null;
        agy: string | null;
    };
    loading: boolean;
    error: string | null;
    lastSyncedAt: number | null;
    refreshCooldowns: Record<string, number>;

    // Actions
    fetchAccounts: () => Promise<void>;
    fetchCurrentAccount: () => Promise<void>;
    fetchActiveTargetAccounts: () => Promise<void>;
    isTargetActiveForAccount: (accountId: string, target: 'platform' | 'ide' | 'agy') => boolean;
    hasAnyActiveTarget: (accountId: string) => boolean;
    clearActiveCliAccount: () => Promise<void>;
    addAccount: (email: string, refreshToken: string) => Promise<void>;
    deleteAccount: (accountId: string) => Promise<void>;
    deleteAccounts: (accountIds: string[]) => Promise<void>;
    switchAccount: (accountId: string, targetIde?: string) => Promise<void>;
    refreshQuota: (accountId: string) => Promise<void>;
    clearAccountValidation: (accountId: string) => Promise<void>;
    recheckAccount: (accountId: string) => Promise<accountService.RecheckResult>;
    refreshActiveAccountQuota: () => Promise<void>;
    refreshAllQuotas: (silent?: boolean) => Promise<accountService.RefreshStats>;
    reorderAccounts: (accountIds: string[]) => Promise<void>;

    // Additional actions
    startOAuthLogin: () => Promise<void>;
    completeOAuthLogin: () => Promise<void>;
    cancelOAuthLogin: () => Promise<void>;
    importV1Accounts: () => Promise<void>;
    importFromDb: () => Promise<void>;
    importFromCustomDb: (path: string) => Promise<void>;
    syncAccountFromDb: () => Promise<void>;
    toggleProxyStatus: (accountId: string, enable: boolean, reason?: string) => Promise<void>;
    warmUpAccounts: () => Promise<string>;
    warmUpAccount: (accountId: string) => Promise<string>;
    updateAccountLabel: (accountId: string, label: string) => Promise<void>;
}

export const useAccountStore = create<AccountState>((set, get) => ({
    accounts: [],
    currentAccount: null,
    currentTargetIde: localStorage.getItem('antigravity_current_target_ide') || 'platform',
    activeTargetAccounts: {
        platform: localStorage.getItem('antigravity_active_platform_account'),
        ide: localStorage.getItem('antigravity_active_ide_account'),
        agy: localStorage.getItem('antigravity_active_agy_account'),
    },
    loading: false,
    error: null,
    lastSyncedAt: null,
    refreshCooldowns: {},

    isTargetActiveForAccount: (accountId: string, target: 'platform' | 'ide' | 'agy') => {
        const targetMap = get().activeTargetAccounts;
        if (targetMap && targetMap[target]) {
            return targetMap[target] === accountId;
        }
        const acc = get().accounts.find(a => a.id === accountId);
        return Boolean(acc?.active_targets?.includes(target));
    },

    hasAnyActiveTarget: (accountId: string) => {
        const targetMap = get().activeTargetAccounts;
        if (targetMap.platform === accountId || targetMap.ide === accountId || targetMap.agy === accountId) return true;
        const acc = get().accounts.find(a => a.id === accountId);
        return Boolean(acc?.active_targets && acc.active_targets.length > 0);
    },

    fetchActiveTargetAccounts: async () => {
        try {
            const targets = await accountService.getActiveTargetAccounts();
            if (targets) {
                if (targets.platform) localStorage.setItem('antigravity_active_platform_account', targets.platform);
                else localStorage.removeItem('antigravity_active_platform_account');

                if (targets.ide) localStorage.setItem('antigravity_active_ide_account', targets.ide);
                else localStorage.removeItem('antigravity_active_ide_account');

                if (targets.agy) localStorage.setItem('antigravity_active_agy_account', targets.agy);
                else localStorage.removeItem('antigravity_active_agy_account');

                set({ activeTargetAccounts: targets });
            }
        } catch (e) {
            console.error('Fetch active target accounts failed:', e);
        }
    },

    clearActiveCliAccount: async () => {
        try {
            await accountService.clearActiveCliAccount();
            localStorage.removeItem('antigravity_active_agy_account');
            const currentTargets = { ...get().activeTargetAccounts, agy: null };
            const updatedAccounts = get().accounts.map(acc => {
                if (!acc.active_targets?.includes('agy')) return acc;
                return {
                    ...acc,
                    active_targets: acc.active_targets.filter(t => t !== 'agy'),
                };
            });
            set({ activeTargetAccounts: currentTargets, accounts: updatedAccounts });
            await get().fetchActiveTargetAccounts();
        } catch (e) {
            console.error('Clear active CLI account failed:', e);
            throw e;
        }
    },

    fetchAccounts: async () => {
        set({ loading: true, error: null });
        try {
            console.log('[Store] Fetching accounts...');
            const [accounts, activeTargets] = await Promise.all([
                accountService.listAccounts(),
                accountService.getActiveTargetAccounts().catch(() => null),
            ]);

            const targetAccounts = activeTargets || get().activeTargetAccounts;
            if (activeTargets) {
                if (activeTargets.platform) localStorage.setItem('antigravity_active_platform_account', activeTargets.platform);
                else localStorage.removeItem('antigravity_active_platform_account');

                if (activeTargets.ide) localStorage.setItem('antigravity_active_ide_account', activeTargets.ide);
                else localStorage.removeItem('antigravity_active_ide_account');

                if (activeTargets.agy) localStorage.setItem('antigravity_active_agy_account', activeTargets.agy);
                else localStorage.removeItem('antigravity_active_agy_account');

                set({ activeTargetAccounts: activeTargets });
            }

            const enrichedAccounts = accounts.map(acc => {
                const targets = new Set<string>();
                if (targetAccounts.platform === acc.id) targets.add('platform');
                if (targetAccounts.ide === acc.id) targets.add('ide');
                if (targetAccounts.agy === acc.id) targets.add('agy');
                return {
                    ...acc,
                    active_targets: Array.from(targets)
                };
            });
            set({ accounts: enrichedAccounts, loading: false });
        } catch (error) {
            console.error('[Store] Fetch accounts failed:', error);
            set({ error: String(error), loading: false });
        }
    },

    fetchCurrentAccount: async () => {
        set({ loading: true, error: null });
        try {
            const account = await accountService.getCurrentAccount();
            const stored = localStorage.getItem('antigravity_current_target_ide');
            await get().fetchActiveTargetAccounts();
            set({
                currentAccount: account,
                currentTargetIde: stored || get().currentTargetIde || 'platform',
                loading: false
            });
        } catch (error) {
            set({ error: String(error), loading: false });
        }
    },

    addAccount: async (email: string, refreshToken: string) => {
        set({ loading: true, error: null });
        try {
            await accountService.addAccount(email, refreshToken);
            await get().fetchAccounts();
            set({ loading: false });
        } catch (error) {
            set({ error: String(error), loading: false });
            throw error;
        }
    },

    deleteAccount: async (accountId: string) => {
        set({ loading: true, error: null });
        try {
            await accountService.deleteAccount(accountId);
            await Promise.all([
                get().fetchAccounts(),
                get().fetchCurrentAccount()
            ]);
            set({ loading: false });
        } catch (error) {
            set({ error: String(error), loading: false });
            throw error;
        }
    },

    deleteAccounts: async (accountIds: string[]) => {
        set({ loading: true, error: null });
        try {
            await accountService.deleteAccounts(accountIds);
            await Promise.all([
                get().fetchAccounts(),
                get().fetchCurrentAccount()
            ]);
            set({ loading: false });
        } catch (error) {
            set({ error: String(error), loading: false });
            throw error;
        }
    },

    switchAccount: async (accountId: string, targetIde?: string) => {
        set({ loading: true, error: null });
        try {
            const resolvedTarget = (targetIde === 'ide' ? 'ide' : (targetIde === 'agy' || targetIde === 'cli' ? 'agy' : 'platform')) as 'platform' | 'ide' | 'agy';
            await accountService.switchAccount(accountId, resolvedTarget);
            localStorage.setItem('antigravity_current_target_ide', resolvedTarget);

            // Update activeTargetAccounts map
            const currentTargets = { ...get().activeTargetAccounts };
            currentTargets[resolvedTarget] = accountId;
            localStorage.setItem(`antigravity_active_${resolvedTarget}_account`, accountId);

            // Immediately update in-memory accounts active_targets
            const updatedAccounts = get().accounts.map(acc => {
                const targets = new Set(acc.active_targets || []);
                if (acc.id !== accountId) {
                    targets.delete(resolvedTarget);
                } else {
                    targets.add(resolvedTarget);
                }
                return {
                    ...acc,
                    active_targets: Array.from(targets)
                };
            });

            set({
                currentTargetIde: resolvedTarget,
                activeTargetAccounts: currentTargets,
                accounts: updatedAccounts,
            });

            // Sequential synchronization prevents race conditions and stale currentAccount
            await get().fetchActiveTargetAccounts();
            await get().fetchCurrentAccount();
            await get().fetchAccounts();
            set({ loading: false });
        } catch (error) {
            const reauth = parseReauthError(error);
            if (reauth) {
                useIdeSlotsStore.getState().setReauthRequired(reauth);
                set({ loading: false });
                throw error;
            }
            set({ error: String(error), loading: false });
            throw error;
        }
    },

    refreshQuota: async (accountId: string) => {
        const currentAcc = get().accounts.find((a) => a.id === accountId);
        const now = Date.now();
        const existingUntil = get().refreshCooldowns[accountId] || 0;
        if (existingUntil > now) {
            const rem = Math.ceil((existingUntil - now) / 1000);
            throw new Error(`REFRESH_COOLDOWN:${rem}s`);
        }

        const isErroredOrDisabled = Boolean(
            currentAcc?.validation_blocked ||
            currentAcc?.proxy_disabled ||
            currentAcc?.disabled ||
            currentAcc?.quota?.is_forbidden
        );
        const cooldownMs = isErroredOrDisabled ? 120_000 : 30_000;

        try {
            const freshQuota = await accountService.fetchAccountQuota(accountId);
            set((state) => ({
                accounts: state.accounts.map((acc) =>
                    acc.id === accountId ? { ...acc, quota: freshQuota } : acc
                ),
                currentAccount:
                    state.currentAccount?.id === accountId
                        ? { ...state.currentAccount, quota: freshQuota }
                        : state.currentAccount,
                lastSyncedAt: Date.now(),
                refreshCooldowns: {
                    ...state.refreshCooldowns,
                    [accountId]: Date.now() + cooldownMs,
                },
            }));
            // Sync full account state (validation_blocked, validation_url / QR link, proxy_disabled)
            await get().fetchAccounts();
        } catch (error) {
            const msg = String(error);
            const match = msg.match(/REFRESH_COOLDOWN:(\d+)s/);
            if (match) {
                const remSecs = Number(match[1]);
                set((state) => ({
                    refreshCooldowns: {
                        ...state.refreshCooldowns,
                        [accountId]: Date.now() + remSecs * 1000,
                    },
                }));
            }
            set({ error: msg });
            throw error;
        }
    },

    recheckAccount: async (accountId: string) => {
        try {
            const res = await accountService.recheckAccount(accountId);
            await get().fetchAccounts();
            return res;
        } catch (error) {
            set({ error: String(error) });
            throw error;
        }
    },

    clearAccountValidation: async (accountId: string) => {
        try {
            await accountService.clearAccountValidation(accountId);
            try {
                const freshQuota = await accountService.fetchAccountQuota(accountId);
                set(state => ({
                    accounts: state.accounts.map(acc =>
                        acc.id === accountId ? { ...acc, validation_blocked: false, validation_blocked_reason: undefined, quota: freshQuota } : acc
                    ),
                    currentAccount: state.currentAccount?.id === accountId
                        ? { ...state.currentAccount, validation_blocked: false, validation_blocked_reason: undefined, quota: freshQuota }
                        : state.currentAccount,
                    lastSyncedAt: Date.now()
                }));
            } catch (quotaErr) {
                await get().fetchAccounts();
                throw quotaErr;
            }
        } catch (error) {
            set({ error: String(error) });
            throw error;
        }
    },

    refreshActiveAccountQuota: async () => {
        const { currentAccount, accounts, activeTargetAccounts } = get();
        const targetIds = new Set<string>();
        if (currentAccount?.id) targetIds.add(currentAccount.id);
        Object.values(activeTargetAccounts).forEach(id => {
            if (id) targetIds.add(id);
        });

        if (targetIds.size === 0 && accounts.length > 0) {
            targetIds.add(accounts[0].id);
        }

        if (targetIds.size === 0) return;

        try {
            for (const id of targetIds) {
                await accountService.fetchAccountQuota(id);
            }
            await get().fetchAccounts();
            set({ lastSyncedAt: Date.now() });
        } catch (error) {
            console.error('[AccountStore] refreshActiveAccountQuota error:', error);
        }
    },

    refreshAllQuotas: async (silent = false) => {
        if (!silent) set({ loading: true, error: null });
        try {
            const stats = await accountService.refreshAllQuotas();
            await get().fetchAccounts();
            if (!silent) set({ loading: false, lastSyncedAt: Date.now() });
            else set({ lastSyncedAt: Date.now() });
            return stats;
        } catch (error) {
            if (!silent) set({ error: String(error), loading: false });
            throw error;
        }
    },

    /**
     * Reorder account list
     * Optimistic update strategy: update local state first then persist to backend for smooth UX
     */
    reorderAccounts: async (accountIds: string[]) => {
        const { accounts } = get();

        // Create map of account ID to account object
        const accountMap = new Map(accounts.map(acc => [acc.id, acc]));

        // Reconstruct accounts array in new order
        const reorderedAccounts = accountIds
            .map(id => accountMap.get(id))
            .filter((acc): acc is Account => acc !== undefined);

        // Append any accounts not in new order (preserve original order)
        const remainingAccounts = accounts.filter(acc => !accountIds.includes(acc.id));
        const finalAccounts = [...reorderedAccounts, ...remainingAccounts];

        // Optimistically update local state
        set({ accounts: finalAccounts });

        try {
            await accountService.reorderAccounts(accountIds);
        } catch (error) {
            // Roll back to previous order if backend persistence fails
            console.error('[AccountStore] Reorder accounts failed:', error);
            set({ accounts });
            throw error;
        }
    },

    startOAuthLogin: async () => {
        set({ loading: true, error: null });
        try {
            await accountService.startOAuthLogin();
            await get().fetchAccounts();
            set({ loading: false });
        } catch (error) {
            set({ error: String(error), loading: false });
            throw error;
        }
    },

    completeOAuthLogin: async () => {
        set({ loading: true, error: null });
        try {
            await accountService.completeOAuthLogin();
            await get().fetchAccounts();
            set({ loading: false });
        } catch (error) {
            set({ error: String(error), loading: false });
            throw error;
        }
    },

    cancelOAuthLogin: async () => {
        try {
            await accountService.cancelOAuthLogin();
            set({ loading: false, error: null });
        } catch (error) {
            console.error('[Store] Cancel OAuth failed:', error);
        }
    },

    importV1Accounts: async () => {
        set({ loading: true, error: null });
        try {
            await accountService.importV1Accounts();
            await get().fetchAccounts();
            set({ loading: false });
        } catch (error) {
            set({ error: String(error), loading: false });
            throw error;
        }
    },

    importFromDb: async () => {
        set({ loading: true, error: null });
        try {
            await accountService.importFromDb();
            await Promise.all([
                get().fetchAccounts(),
                get().fetchCurrentAccount()
            ]);
            set({ loading: false });
        } catch (error) {
            set({ error: String(error), loading: false });
            throw error;
        }
    },

    importFromCustomDb: async (path: string) => {
        set({ loading: true, error: null });
        try {
            await accountService.importFromCustomDb(path);
            await Promise.all([
                get().fetchAccounts(),
                get().fetchCurrentAccount()
            ]);
            set({ loading: false });
        } catch (error) {
            set({ error: String(error), loading: false });
            throw error;
        }
    },

    syncAccountFromDb: async () => {
        try {
            const syncedAccount = await accountService.syncAccountFromDb();
            if (syncedAccount) {
                console.log('[AccountStore] Account synced from DB:', syncedAccount.email);
                await get().fetchAccounts();
                set({ currentAccount: syncedAccount });
            }
        } catch (error) {
            console.error('[AccountStore] Sync from DB failed:', error);
        }
    },

    toggleProxyStatus: async (accountId: string, enable: boolean, reason?: string) => {
        try {
            await accountService.toggleProxyStatus(accountId, enable, reason);
            await get().fetchAccounts();
            // When re-enabling a disabled account, automatically refresh quota/health once
            // so any underlying errors or expired tokens surface immediately.
            if (enable) {
                try {
                    await get().refreshQuota(accountId);
                } catch (refreshErr) {
                    console.warn('[AccountStore] Post-enable refresh skipped or failed:', refreshErr);
                }
            }
        } catch (error) {
            console.error('[AccountStore] Toggle proxy status failed:', error);
            throw error;
        }
    },

    warmUpAccounts: async () => {
        set({ loading: true, error: null });
        try {
            const result = await accountService.warmUpAllAccounts();
            set({ loading: false });
            return result;
        } catch (error) {
            set({ error: String(error), loading: false });
            throw error;
        } finally {
            await get().fetchAccounts();
        }
    },

    warmUpAccount: async (accountId: string) => {
        try {
            const result = await accountService.warmUpAccount(accountId);
            const freshQuota = await accountService.fetchAccountQuota(accountId);
            set(state => ({
                accounts: state.accounts.map(acc =>
                    acc.id === accountId ? { ...acc, quota: freshQuota } : acc
                ),
                currentAccount: state.currentAccount?.id === accountId
                    ? { ...state.currentAccount, quota: freshQuota }
                    : state.currentAccount,
                lastSyncedAt: Date.now()
            }));
            return result;
        } catch (error) {
            set({ error: String(error) });
            throw error;
        }
    },

    updateAccountLabel: async (accountId: string, label: string) => {
        try {
            await accountService.updateAccountLabel(accountId, label);
            // Optimistically update local state
            const { accounts } = get();
            const updatedAccounts = accounts.map(acc =>
                acc.id === accountId ? { ...acc, custom_label: label || undefined } : acc
            );
            set({ accounts: updatedAccounts });
        } catch (error) {
            console.error('[AccountStore] Update label failed:', error);
            throw error;
        }
    },
}));
