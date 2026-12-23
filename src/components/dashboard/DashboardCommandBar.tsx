/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
import { Cpu, Download, RefreshCw, ShieldCheck, Sparkles, Zap } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import AddAccountDialog from '../accounts/AddAccountDialog';
import { Account } from '../../types/account';
import { cn } from '../../utils/cn';

interface DashboardCommandBarProps {
    currentAccount: Account | null;
    isAutoWarmEnabled: boolean;
    isMemoryPurging: boolean;
    isRefreshing: boolean;
    onToggleAutoWarm: () => void;
    onPurgeMemory: () => void;
    onAddAccount: (email: string, refreshToken: string) => Promise<void>;
    onRefreshCurrent: () => void;
    onExport: () => void;
}

export default function DashboardCommandBar({
    currentAccount,
    isAutoWarmEnabled,
    isMemoryPurging,
    isRefreshing,
    onToggleAutoWarm,
    onPurgeMemory,
    onAddAccount,
    onRefreshCurrent,
    onExport,
}: DashboardCommandBarProps) {
    const { t } = useTranslation();
    const displayName = currentAccount?.name || currentAccount?.email.split('@')[0];

    return (
        <header className="rounded-2xl p-4 sm:p-5 bg-white/80 dark:bg-[#0d1214]/85 backdrop-blur-xl border border-slate-200/80 dark:border-white/10 shadow-sm flex flex-col lg:flex-row lg:items-center justify-between gap-4">
            <div className="min-w-0">
                <div className="flex items-center gap-2.5 flex-wrap">
                    <h1 className="text-xl sm:text-2xl font-black tracking-tight text-slate-900 dark:text-white">
                        {currentAccount
                            ? t('dashboard.hello_user', {
                                  name: displayName,
                                  defaultValue: `Hello, ${displayName}`,
                              })
                            : t('dashboard.hello', 'Shield Operations')}
                    </h1>
                    <span
                        className="inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-[11px] font-bold border"
                        style={{
                            backgroundColor: 'var(--color-badge-bg)',
                            color: 'var(--color-badge-text)',
                            borderColor: 'var(--color-badge-border)',
                            boxShadow: '0 0 12px var(--color-accent-glow)',
                        }}
                    >
                        <ShieldCheck className="w-3.5 h-3.5" />
                        {t('dashboard.shield_active', 'Shield Active')}
                    </span>
                </div>
                <p className="text-xs text-slate-500 dark:text-slate-400 flex items-center gap-1.5 mt-1 font-medium">
                    <Zap className="w-3.5 h-3.5 shrink-0" style={{ color: 'var(--color-accent)' }} />
                    <span className="truncate">
                        {t('dashboard.shield_subtitle', 'Antigravity Shield Gateway • Enterprise AI Rotation & Quota Guard')}
                    </span>
                </p>
            </div>

            <div className="flex items-center gap-2 flex-wrap shrink-0">
                <button
                    type="button"
                    onClick={onToggleAutoWarm}
                    className={cn(
                        'px-3 py-2 text-xs font-bold rounded-xl transition-colors duration-200 flex items-center gap-1.5 border cursor-pointer',
                        isAutoWarmEnabled
                            ? 'bg-amber-500/10 hover:bg-amber-500/20 text-amber-700 dark:text-amber-400 border-amber-500/30'
                            : 'bg-slate-100 dark:bg-white/5 hover:bg-slate-200 dark:hover:bg-white/10 text-slate-500 dark:text-slate-400 border-slate-200 dark:border-white/10'
                    )}
                    title={t('settings.warmup.title', 'Auto-Warm (100% Quota Recovery Warmup)')}
                >
                    <Sparkles className={cn('w-3.5 h-3.5', isAutoWarmEnabled && 'text-amber-500')} />
                    <span className="hidden sm:inline">{t('dashboard.auto_warm', 'Auto-Warm')}</span>
                    <span
                        className={cn(
                            'w-2 h-2 rounded-full',
                            isAutoWarmEnabled ? 'bg-amber-500 animate-pulse motion-reduce:animate-none' : 'bg-slate-400'
                        )}
                    />
                </button>

                <button
                    type="button"
                    onClick={onPurgeMemory}
                    disabled={isMemoryPurging}
                    className={cn(
                        'px-3 py-2 text-xs font-bold rounded-xl transition-colors duration-200 flex items-center gap-1.5 border cursor-pointer',
                        'bg-slate-100 dark:bg-white/5 hover:bg-slate-200 dark:hover:bg-white/10 text-slate-700 dark:text-slate-300 border-slate-200 dark:border-white/10',
                        isMemoryPurging && 'opacity-70 cursor-not-allowed'
                    )}
                    title={t('dashboard.purge_ram_title', 'Trim idle Antigravity memory & purge working sets')}
                >
                    <Cpu
                        className={cn('w-3.5 h-3.5', isMemoryPurging && 'animate-spin text-amber-500 motion-reduce:animate-none')}
                        style={isMemoryPurging ? undefined : { color: 'var(--color-accent)' }}
                    />
                    <span className="hidden sm:inline">
                        {isMemoryPurging ? t('dashboard.purging_ram', 'Purging...') : t('dashboard.purge_ram', 'Purge RAM')}
                    </span>
                </button>

                <button
                    type="button"
                    onClick={onExport}
                    className="px-3 py-2 text-xs font-bold rounded-xl transition-colors duration-200 flex items-center gap-1.5 border cursor-pointer bg-slate-100 dark:bg-white/5 hover:bg-slate-200 dark:hover:bg-white/10 text-slate-700 dark:text-slate-300 border-slate-200 dark:border-white/10"
                    title={t('dashboard.export_data', 'Export Accounts')}
                >
                    <Download className="w-3.5 h-3.5" style={{ color: 'var(--color-accent)' }} />
                    <span className="hidden md:inline">{t('dashboard.export_short', 'Export')}</span>
                </button>

                <AddAccountDialog onAdd={onAddAccount} />

                <button
                    type="button"
                    onClick={onRefreshCurrent}
                    disabled={isRefreshing || !currentAccount}
                    className={cn(
                        'px-3.5 py-2 text-white text-xs font-bold rounded-xl transition-opacity duration-200 flex items-center gap-1.5 border cursor-pointer',
                        isRefreshing || !currentAccount ? 'opacity-60 cursor-not-allowed' : 'hover:opacity-90 active:scale-[0.98]'
                    )}
                    style={{
                        backgroundColor: 'var(--color-primary-btn)',
                        borderColor: 'var(--color-badge-border)',
                        boxShadow: '0 2px 10px var(--color-accent-glow)',
                    }}
                    title={isRefreshing ? t('dashboard.refreshing') : t('dashboard.refresh_quota')}
                >
                    <RefreshCw className={cn('w-3.5 h-3.5', isRefreshing && 'animate-spin motion-reduce:animate-none')} />
                    <span className="hidden sm:inline">{isRefreshing ? t('dashboard.refreshing') : t('dashboard.refresh_quota')}</span>
                </button>
            </div>
        </header>
    );
}
