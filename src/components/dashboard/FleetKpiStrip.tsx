/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
import { AlertTriangle, Bot, Sparkles, Users } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { cn } from '../../utils/cn';

export interface FleetKpiStats {
    total: number;
    avgGemini: number;
    avgGeminiImage: number;
    avgClaude: number;
    lowQuota: number;
}

interface FleetKpiStripProps {
    stats: FleetKpiStats;
}

export default function FleetKpiStrip({ stats }: FleetKpiStripProps) {
    const { t } = useTranslation();

    const cardCls =
        'bg-white/80 dark:bg-[#0d1214]/85 backdrop-blur-xl rounded-2xl p-4 sm:p-5 shadow-sm border border-slate-200/80 dark:border-white/10 transition-all duration-200 flex flex-col justify-between hover:border-[var(--color-badge-border)]';

    return (
        <section
            aria-label={t('dashboard.kpi_section_label', 'Fleet quota metrics')}
            className="grid grid-cols-2 lg:grid-cols-4 gap-3.5 sm:gap-4"
        >
            {/* Total Accounts */}
            <div className={cardCls}>
                <div className="flex items-center justify-between mb-3">
                    <div
                        className="p-2 rounded-xl border"
                        style={{
                            backgroundColor: 'var(--color-badge-bg)',
                            borderColor: 'var(--color-badge-border)',
                        }}
                    >
                        <Users className="w-4 h-4" style={{ color: 'var(--color-accent)' }} />
                    </div>
                    <span className="text-[10px] font-bold uppercase tracking-wider px-2 py-0.5 rounded-md bg-slate-100 dark:bg-white/5 text-slate-500 dark:text-slate-400">
                        {t('dashboard.pool', 'POOL')}
                    </span>
                </div>
                <div>
                    <div className="text-2xl sm:text-3xl font-black text-slate-900 dark:text-white tracking-tight tabular-nums">
                        {stats.total}
                    </div>
                    <div className="text-xs font-semibold text-slate-500 dark:text-slate-400 mt-0.5">
                        {t('dashboard.total_accounts')}
                    </div>
                </div>
                <div className="w-full bg-slate-100 dark:bg-white/5 h-1.5 rounded-full overflow-hidden mt-3.5">
                    <div className="h-full rounded-full w-full" style={{ backgroundColor: 'var(--color-accent)' }} />
                </div>
            </div>

            {/* Avg Gemini Pro */}
            <div className={cardCls}>
                <div className="flex items-center justify-between mb-3">
                    <div
                        className="p-2 rounded-xl border"
                        style={{
                            backgroundColor: 'var(--color-badge-bg)',
                            borderColor: 'var(--color-badge-border)',
                        }}
                    >
                        <Sparkles className="w-4 h-4" style={{ color: 'var(--color-accent)' }} />
                    </div>
                    <span
                        className={cn(
                            'text-[10px] font-bold uppercase tracking-wider px-2 py-0.5 rounded-md',
                            stats.avgGemini < 50 && 'bg-amber-500/15 text-amber-700 dark:text-amber-400'
                        )}
                        style={
                            stats.avgGemini >= 50
                                ? {
                                      backgroundColor: 'var(--color-badge-bg)',
                                      color: 'var(--color-badge-text)',
                                  }
                                : undefined
                        }
                    >
                        {stats.avgGemini >= 50 ? t('dashboard.quota_sufficient') : t('dashboard.quota_low')}
                    </span>
                </div>
                <div>
                    <div className="text-2xl sm:text-3xl font-black text-slate-900 dark:text-white tracking-tight tabular-nums">
                        {stats.avgGemini}%
                    </div>
                    <div className="text-xs font-semibold text-slate-500 dark:text-slate-400 mt-0.5">
                        {t('dashboard.avg_gemini')}
                    </div>
                </div>
                <div className="w-full bg-slate-100 dark:bg-white/5 h-1.5 rounded-full overflow-hidden mt-3.5">
                    <div
                        className={cn('h-full rounded-full transition-all duration-500', stats.avgGemini < 50 && 'bg-amber-500')}
                        style={{
                            width: `${Math.min(100, Math.max(0, stats.avgGemini))}%`,
                            backgroundColor: stats.avgGemini >= 50 ? 'var(--color-accent)' : undefined,
                        }}
                    />
                </div>
            </div>

            {/* Avg Claude (dynamic theme variables) */}
            <div className={cardCls}>
                <div className="flex items-center justify-between mb-3">
                    <div
                        className="p-2 rounded-xl border"
                        style={{
                            backgroundColor: 'var(--color-badge-bg)',
                            borderColor: 'var(--color-badge-border)',
                        }}
                    >
                        <Bot className="w-4 h-4" style={{ color: 'var(--color-accent)' }} />
                    </div>
                    <span
                        className={cn(
                            'text-[10px] font-bold uppercase tracking-wider px-2 py-0.5 rounded-md',
                            stats.avgClaude < 50 && 'bg-amber-500/15 text-amber-700 dark:text-amber-400'
                        )}
                        style={
                            stats.avgClaude >= 50
                                ? {
                                      backgroundColor: 'var(--color-badge-bg)',
                                      color: 'var(--color-badge-text)',
                                  }
                                : undefined
                        }
                    >
                        {stats.avgClaude >= 50 ? t('dashboard.quota_sufficient') : t('dashboard.quota_low')}
                    </span>
                </div>
                <div>
                    <div className="text-2xl sm:text-3xl font-black text-slate-900 dark:text-white tracking-tight tabular-nums">
                        {stats.avgClaude}%
                    </div>
                    <div className="text-xs font-semibold text-slate-500 dark:text-slate-400 mt-0.5">
                        {t('dashboard.avg_claude')}
                    </div>
                </div>
                <div className="w-full bg-slate-100 dark:bg-white/5 h-1.5 rounded-full overflow-hidden mt-3.5">
                    <div
                        className={cn('h-full rounded-full transition-all duration-500', stats.avgClaude < 50 && 'bg-amber-500')}
                        style={{
                            width: `${Math.min(100, Math.max(0, stats.avgClaude))}%`,
                            backgroundColor: stats.avgClaude >= 50 ? 'var(--color-accent)' : undefined,
                        }}
                    />
                </div>
            </div>

            {/* Low Quota Attention */}
            <div className={cn(cardCls, stats.lowQuota > 0 && 'hover:border-amber-500/40')}>
                <div className="flex items-center justify-between mb-3">
                    <div className="p-2 bg-amber-500/10 border border-amber-500/20 rounded-xl">
                        <AlertTriangle className="w-4 h-4 text-amber-600 dark:text-amber-400" />
                    </div>
                    {stats.lowQuota > 0 ? (
                        <span className="text-[10px] font-bold uppercase tracking-wider px-2 py-0.5 rounded-md bg-rose-500/15 text-rose-700 dark:text-rose-400 animate-pulse motion-reduce:animate-none">
                            {t('dashboard.attention', 'ATTENTION')}
                        </span>
                    ) : (
                        <span
                            className="text-[10px] font-bold uppercase tracking-wider px-2 py-0.5 rounded-md"
                            style={{
                                backgroundColor: 'var(--color-badge-bg)',
                                color: 'var(--color-badge-text)',
                            }}
                        >
                            {t('dashboard.healthy', 'HEALTHY')}
                        </span>
                    )}
                </div>
                <div>
                    <div className="text-2xl sm:text-3xl font-black text-slate-900 dark:text-white tracking-tight tabular-nums">
                        {stats.lowQuota}
                    </div>
                    <div className="text-xs font-semibold text-slate-500 dark:text-slate-400 mt-0.5">
                        {t('dashboard.low_quota_accounts')}
                    </div>
                </div>
                <div className="text-[10px] text-slate-500 dark:text-slate-400 mt-3.5 truncate">
                    {t('dashboard.quota_desc')}
                </div>
            </div>
        </section>
    );
}
