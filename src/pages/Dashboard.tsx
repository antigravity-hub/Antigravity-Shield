/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
import { save } from '@tauri-apps/plugin-dialog';
import { ArrowRight, Download, Users } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { useNavigate } from 'react-router-dom';
import { showToast } from '../components/common/ToastContainer';
import VerificationRequiredBanner from '../components/common/VerificationRequiredBanner';
import ActiveProjectsCard from '../components/dashboard/ActiveProjectsCard';
import BestAccounts from '../components/dashboard/BestAccounts';
import CurrentAccount from '../components/dashboard/CurrentAccount';
import DashboardCommandBar from '../components/dashboard/DashboardCommandBar';
import FleetKpiStrip from '../components/dashboard/FleetKpiStrip';
import FleetVelocityGauge from '../components/dashboard/FleetVelocityGauge';
import NetworkHealthPulse from '../components/dashboard/NetworkHealthPulse';
import SessionWatchtowerCard from '../components/dashboard/SessionWatchtowerCard';
import AntigravityRtlCard from '../components/settings/AntigravityRtlCard';
import { findImageQuotaModel, findQuotaModel } from '../config/modelConfig';
import { CONTAINER_MAX_WIDTH } from '../constants/layout';
import { exportAccounts } from '../services/accountService';
import { useAccountStore } from '../stores/useAccountStore';
import { useConfigStore } from '../stores/useConfigStore';
import { useMemoryStore } from '../stores/useMemoryStore';
import { Account } from '../types/account';
import { isTauri } from '../utils/env';
import { getDistinctCapacityUnits } from '../utils/familyGroup';
import { request as invoke } from '../utils/request';
import { isRtlRegionTimezone } from '../utils/timezone';

function Dashboard() {
    const { t } = useTranslation();
    const navigate = useNavigate();
    const {
        accounts,
        currentAccount,
        fetchAccounts,
        fetchCurrentAccount,
        switchAccount,
        addAccount,
        refreshQuota,
        loading,
    } = useAccountStore();
    const { config, loadConfig, toggleAutoWarm } = useConfigStore();
    const { isPurging: isMemoryPurging, purgeMemory } = useMemoryStore();

    const [isRefreshing, setIsRefreshing] = useState(false);
    const isSwitchingRef = useRef(false);

    const isAutoWarmEnabled = config?.scheduled_warmup?.enabled ?? true;

    const stats = useMemo(() => {
        const capacityUnits = getDistinctCapacityUnits(accounts, currentAccount?.id);
        const getGeminiPro = (a: Account) => {
            const m = findQuotaModel(a.quota?.models, 'gemini-pro');
            return m && typeof m.percentage === 'number' ? m.percentage : null;
        };
        const getGeminiImage = (a: Account) => {
            const m = findImageQuotaModel(a.quota?.models);
            return m && typeof m.percentage === 'number' ? m.percentage : null;
        };
        const getClaude = (a: Account) => {
            const m = findQuotaModel(a.quota?.models, 'claude');
            return m && typeof m.percentage === 'number' ? m.percentage : null;
        };

        const geminiList = capacityUnits.map(getGeminiPro).filter((q): q is number => q !== null);
        const imgList = capacityUnits.map(getGeminiImage).filter((q): q is number => q !== null);
        const claudeList = capacityUnits.map(getClaude).filter((q): q is number => q !== null);

        const lowQuota = capacityUnits.filter((a) => {
            if (a.quota?.is_forbidden) return false;
            const g = getGeminiPro(a);
            const c = getClaude(a);
            return (g !== null && g < 20) || (c !== null && c < 20);
        }).length;

        const avg = (arr: number[]) =>
            arr.length > 0 ? Math.round(arr.reduce((sum, v) => sum + v, 0) / arr.length) : 0;

        return {
            total: accounts.length,
            avgGemini: avg(geminiList),
            avgGeminiImage: avg(imgList),
            avgClaude: avg(claudeList),
            lowQuota,
        };
    }, [accounts, currentAccount?.id]);

    const handleSwitch = async (accountId: string) => {
        if (loading || isSwitchingRef.current) return;
        isSwitchingRef.current = true;
        try {
            await switchAccount(accountId);
            showToast(t('dashboard.toast.switch_success'), 'success');
        } catch (error) {
            showToast(`${t('dashboard.toast.switch_error')}: ${error}`, 'error');
        } finally {
            setTimeout(() => {
                isSwitchingRef.current = false;
            }, 1000);
        }
    };

    const handleAddAccount = async (email: string, refreshToken: string) => {
        await addAccount(email, refreshToken);
        await fetchAccounts();
    };

    const handleRefreshCurrent = async () => {
        if (!currentAccount) return;
        setIsRefreshing(true);
        try {
            await refreshQuota(currentAccount.id);
            await fetchCurrentAccount();
            showToast(t('dashboard.toast.refresh_success'), 'success');
        } catch (error) {
            showToast(`${t('dashboard.toast.refresh_error')}: ${error}`, 'error');
        } finally {
            setIsRefreshing(false);
        }
    };

    const handleToggleAutoWarm = async () => {
        try {
            await toggleAutoWarm();
            showToast(
                !isAutoWarmEnabled
                    ? t('settings.warmup.enabled_toast', 'Auto-Warm enabled')
                    : t('settings.warmup.disabled_toast', 'Auto-Warm disabled'),
                'info'
            );
        } catch (err) {
            showToast(String(err), 'error');
        }
    };

    const handleExport = async () => {
        try {
            if (accounts.length === 0) {
                showToast(t('dashboard.toast.export_no_accounts'), 'warning');
                return;
            }
            const response = await exportAccounts(accounts.map((acc) => acc.id));
            if (!response.accounts || response.accounts.length === 0) {
                showToast(t('dashboard.toast.export_no_accounts'), 'warning');
                return;
            }
            const content = JSON.stringify(response.accounts, null, 2);
            const fileName = `antigravity_accounts_${new Date().toISOString().split('T')[0]}.json`;
            if (isTauri()) {
                const path = await save({
                    filters: [{ name: 'JSON', extensions: ['json'] }],
                    defaultPath: fileName,
                });
                if (!path) return;
                await invoke('save_text_file', { path, content });
                showToast(t('dashboard.toast.export_success', { path }), 'success');
            } else {
                const blob = new Blob([content], { type: 'application/json' });
                const url = URL.createObjectURL(blob);
                const a = document.createElement('a');
                a.href = url;
                a.download = fileName;
                document.body.appendChild(a);
                a.click();
                document.body.removeChild(a);
                URL.revokeObjectURL(url);
                showToast(t('dashboard.toast.export_success', { path: fileName }), 'success');
            }
        } catch (error: unknown) {
            showToast(`${t('dashboard.toast.export_error')}: ${String(error)}`, 'error');
        }
    };

    useEffect(() => {
        fetchAccounts();
        fetchCurrentAccount();
        loadConfig();
    }, []);

    return (
        <div className="h-full w-full overflow-y-auto">
            <div className={`p-4 sm:p-6 space-y-5 ${CONTAINER_MAX_WIDTH}`} style={{ position: 'relative', zIndex: 1 }}>
                {/* 1. Command Bar */}
                <DashboardCommandBar
                    currentAccount={currentAccount}
                    isAutoWarmEnabled={isAutoWarmEnabled}
                    isMemoryPurging={isMemoryPurging}
                    isRefreshing={isRefreshing}
                    onToggleAutoWarm={handleToggleAutoWarm}
                    onPurgeMemory={() => purgeMemory()}
                    onAddAccount={handleAddAccount}
                    onRefreshCurrent={handleRefreshCurrent}
                    onExport={handleExport}
                />

                {/* 2. Verification Alert Banner */}
                <VerificationRequiredBanner accounts={accounts} />

                {/* 3. Fleet KPI Strip (Above-the-Fold Vitals) */}
                <FleetKpiStrip stats={stats} />

                {/* 4. Primary Bento Row: Session Watchtower & Active Engine */}
                <div className="grid grid-cols-1 xl:grid-cols-12 gap-4 items-stretch">
                    <div className="xl:col-span-7 min-w-0 flex flex-col">
                        <SessionWatchtowerCard />
                    </div>
                    <div className="xl:col-span-5 min-w-0 flex flex-col">
                        <CurrentAccount account={currentAccount} onSwitch={() => navigate('/accounts')} />
                    </div>
                </div>

                {/* 5. Secondary Bento Row: Routing Picks & Burn Velocity */}
                <div className="grid grid-cols-1 lg:grid-cols-12 gap-4 items-stretch">
                    <div className="lg:col-span-6 min-w-0 flex flex-col">
                        <BestAccounts
                            accounts={accounts}
                            currentAccountId={currentAccount?.id}
                            onSwitch={handleSwitch}
                        />
                    </div>
                    <div className="lg:col-span-6 min-w-0 flex flex-col">
                        <FleetVelocityGauge
                            accounts={accounts}
                            currentAccount={currentAccount}
                            className="h-full"
                        />
                    </div>
                </div>

                {/* 6. Active Projects Telemetry */}
                <ActiveProjectsCard />

                {/* 7. Network Health & Regional RTL Settings */}
                <NetworkHealthPulse onOpenProxySettings={() => navigate('/settings')} />
                {isRtlRegionTimezone() && <AntigravityRtlCard compact={true} />}

                {/* 8. Quick Operations Footer */}
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-4 pt-1">
                    <button
                        type="button"
                        onClick={() => navigate('/accounts')}
                        className="bg-white/80 dark:bg-[#0d1214]/85 backdrop-blur-xl rounded-2xl p-4 sm:p-5 shadow-sm border border-slate-200/80 dark:border-white/10 hover:border-[var(--color-badge-border)] transition-all duration-200 flex items-center justify-between group cursor-pointer text-left rtl:text-right"
                    >
                        <div className="flex items-center gap-3.5">
                            <div
                                className="p-2.5 rounded-xl border"
                                style={{
                                    backgroundColor: 'var(--color-badge-bg)',
                                    borderColor: 'var(--color-badge-border)',
                                    color: 'var(--color-accent)',
                                }}
                            >
                                <Users className="w-5 h-5" />
                            </div>
                            <div>
                                <span className="text-slate-900 dark:text-white font-bold text-sm block">
                                    {t('dashboard.view_all_accounts')}
                                </span>
                                <span className="text-xs text-slate-500 dark:text-slate-400 font-medium">
                                    {t('dashboard.manage_accounts_desc', 'Manage, rotate and inspect accounts')}
                                </span>
                            </div>
                        </div>
                        <ArrowRight
                            className="w-5 h-5 text-slate-400 group-hover:translate-x-1 rtl:rotate-180 rtl:group-hover:-translate-x-1 transition-transform"
                            style={{ color: 'var(--color-accent)' }}
                        />
                    </button>

                    <button
                        type="button"
                        onClick={handleExport}
                        className="bg-white/80 dark:bg-[#0d1214]/85 backdrop-blur-xl rounded-2xl p-4 sm:p-5 shadow-sm border border-slate-200/80 dark:border-white/10 hover:border-[var(--color-badge-border)] transition-all duration-200 flex items-center justify-between group cursor-pointer text-left rtl:text-right"
                    >
                        <div className="flex items-center gap-3.5">
                            <div
                                className="p-2.5 rounded-xl border"
                                style={{
                                    backgroundColor: 'var(--color-badge-bg)',
                                    borderColor: 'var(--color-badge-border)',
                                    color: 'var(--color-accent)',
                                }}
                            >
                                <Download className="w-5 h-5" />
                            </div>
                            <div>
                                <span className="text-slate-900 dark:text-white font-bold text-sm block">
                                    {t('dashboard.export_data')}
                                </span>
                                <span className="text-xs text-slate-500 dark:text-slate-400 font-medium">
                                    {t('dashboard.export_accounts_desc', 'Export encrypted backup of active accounts')}
                                </span>
                            </div>
                        </div>
                        <Download
                            className="w-5 h-5 text-slate-400 group-hover:translate-y-0.5 transition-transform"
                            style={{ color: 'var(--color-accent)' }}
                        />
                    </button>
                </div>
            </div>
        </div>
    );
}

export default Dashboard;
