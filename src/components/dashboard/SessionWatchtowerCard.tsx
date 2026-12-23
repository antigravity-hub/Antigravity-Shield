/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
import { useState, useEffect, useCallback, useRef } from 'react';
import {
    Activity,
    AlertOctagon,
    CheckCircle2,
    Clock,
    Copy,
    ExternalLink,
    Hourglass,
    PauseCircle,
    Radar,
    RefreshCw,
} from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { request as invoke } from '../../utils/request';
import { useAccountStore } from '../../stores/useAccountStore';
import { useIdeSlotsStore } from '../../stores/useIdeSlotsStore';
import { selectBestAccountForSlot } from '../../utils/bestAccount';
import { showToast } from '../common/ToastContainer';
import { cn } from '../../utils/cn';

export interface WatchedSessionItem {
    conversation_id: string;
    title: string;
    project_name: string;
    workspace_path: string;
    source: 'ide' | 'platform' | 'cli' | string;
    health_state: 'quota_blocked' | 'error_halted' | 'stalled' | 'active' | string;
    reason: string;
    reset_in_text: string | null;
    estimated_reset_ts: number | null;
    ready_to_resume: boolean;
    step_count: number;
    last_activity_ts: number;
    subagent_name: string | null;
    account_email: string | null;
}

export interface SessionWatchtowerReport {
    scanned_at: number;
    window_hours: number;
    active_count: number;
    attention_count: number;
    quota_blocked_count: number;
    error_halted_count: number;
    stalled_count: number;
    sessions: WatchedSessionItem[];
}

type SourceFilter = 'all' | 'ide' | 'platform' | 'cli';
type WindowHours = 4 | 12 | 24 | 168;

const SOURCES: { key: SourceFilter; label: string }[] = [
    { key: 'all', label: 'All' },
    { key: 'ide', label: 'IDE' },
    { key: 'platform', label: 'Platform' },
    { key: 'cli', label: 'CLI' },
];

const WINDOWS: { hours: WindowHours; label: string }[] = [
    { hours: 4, label: '4H' },
    { hours: 12, label: '12H' },
    { hours: 24, label: '24H' },
    { hours: 168, label: '7D' },
];

function formatRelative(tsSec: number): string {
    if (!tsSec) return '—';
    const diff = Math.max(0, Math.floor(Date.now() / 1000) - tsSec);
    if (diff < 60) return `${diff}s`;
    if (diff < 3600) return `${Math.floor(diff / 60)}m`;
    if (diff < 86400) return `${Math.floor(diff / 3600)}h`;
    return `${Math.floor(diff / 86400)}d`;
}

function stateVisuals(item: WatchedSessionItem) {
    if (item.health_state === 'quota_blocked') {
        if (item.ready_to_resume) {
            return {
                border: 'border-emerald-500/40',
                badge: 'bg-emerald-500/15 text-emerald-600 dark:text-emerald-400 border-emerald-500/30',
                icon: CheckCircle2,
                labelKey: 'dashboard.watchtower.state_ready',
                labelDefault: 'Ready to Resume',
            };
        }
        return {
            border: 'border-amber-500/40',
            badge: 'bg-amber-500/15 text-amber-700 dark:text-amber-400 border-amber-500/30',
            icon: Hourglass,
            labelKey: 'dashboard.watchtower.state_quota',
            labelDefault: 'Quota Blocked',
        };
    }
    if (item.health_state === 'error_halted') {
        return {
            border: 'border-rose-500/40',
            badge: 'bg-rose-500/15 text-rose-700 dark:text-rose-400 border-rose-500/30',
            icon: AlertOctagon,
            labelKey: 'dashboard.watchtower.state_error',
            labelDefault: 'Error Halted',
        };
    }
    if (item.health_state === 'stalled') {
        return {
            border: 'border-amber-500/30',
            badge: 'bg-amber-500/10 text-amber-700 dark:text-amber-300 border-amber-500/25',
            icon: PauseCircle,
            labelKey: 'dashboard.watchtower.state_stalled',
            labelDefault: 'Stalled',
        };
    }
    return {
        border: 'border-slate-200/80 dark:border-white/10',
        badge: 'border',
        icon: Activity,
        labelKey: 'dashboard.watchtower.state_active',
        labelDefault: 'Active',
    };
}

export default function SessionWatchtowerCard() {
    const { t } = useTranslation();
    const { accounts, currentAccount, activeTargetAccounts } = useAccountStore();

    const [source, setSource] = useState<SourceFilter>('all');
    const [hours, setHours] = useState<WindowHours>(24);
    const [report, setReport] = useState<SessionWatchtowerReport | null>(null);
    const [loading, setLoading] = useState(true);
    const [refreshing, setRefreshing] = useState(false);
    const [error, setError] = useState<string | null>(null);
    const mountedRef = useRef(true);
    const hasDataRef = useRef(false);

    const fetchReport = useCallback(async (silent = false) => {
        if (!silent && !hasDataRef.current) setLoading(true);
        setRefreshing(true);
        setError(null);
        try {
            const res = await invoke<SessionWatchtowerReport>('get_session_watchtower', {
                hours,
                sourceFilter: source === 'all' ? null : source,
                includeActive: true,
            });
            if (mountedRef.current) {
                hasDataRef.current = true;
                setReport(res);
            }
        } catch (err) {
            if (mountedRef.current) setError(String(err));
        } finally {
            if (mountedRef.current) {
                setLoading(false);
                setRefreshing(false);
            }
        }
    }, [hours, source]);

    useEffect(() => {
        mountedRef.current = true;
        fetchReport();
        const timer = window.setInterval(() => {
            if (document.visibilityState === 'visible') {
                fetchReport(true);
            }
        }, 45_000);
        return () => {
            mountedRef.current = false;
            window.clearInterval(timer);
        };
    }, [fetchReport]);

    const handleCopy = async (text: string, msg: string) => {
        try {
            await navigator.clipboard.writeText(text);
            showToast(msg, 'success');
        } catch {
            showToast(t('dashboard.watchtower.copy_failed', 'Clipboard copy failed'), 'error');
        }
    };

    const handleOpenProject = async (item: WatchedSessionItem) => {
        if (!item.workspace_path) {
            showToast(t('dashboard.watchtower.no_workspace', 'No workspace path linked to this session'), 'warning');
            return;
        }
        const matched = selectBestAccountForSlot(accounts, {
            preferredEmail: item.account_email || undefined,
            activeIdeAccountId: activeTargetAccounts?.ide,
            currentAccount,
        });
        if (!matched) {
            showToast(t('accounts.no_usable_account', 'No active account available'), 'error');
            return;
        }
        try {
            const slot = await useIdeSlotsStore.getState().launchSlot(matched.id, item.workspace_path, null);
            if (slot) {
                showToast(`${item.project_name} → ${slot.slot_id}`, 'success');
            }
        } catch (err) {
            showToast(String(err), 'error');
        }
    };

    const attentionCount = report?.attention_count ?? 0;
    const activeCount = report?.active_count ?? 0;
    const items = report?.sessions ?? [];

    return (
        <section
            aria-label={t('dashboard.watchtower.title', 'Session Watchtower')}
            className={cn(
                'rounded-2xl p-4 sm:p-5 backdrop-blur-xl border transition-colors duration-200',
                'bg-white/85 dark:bg-[#0d1214]/90 shadow-sm',
                attentionCount > 0
                    ? 'border-amber-500/40 dark:border-amber-500/35'
                    : 'border-slate-200/80 dark:border-white/10'
            )}
        >
            {/* Header Bar */}
            <div className="flex flex-col md:flex-row md:items-center justify-between gap-3 mb-4">
                <div className="flex items-center gap-3 min-w-0">
                    <div
                        className="p-2.5 rounded-xl border shrink-0"
                        style={{
                            backgroundColor: 'var(--color-badge-bg)',
                            borderColor: 'var(--color-badge-border)',
                            color: 'var(--color-accent)',
                            boxShadow: attentionCount > 0 ? undefined : '0 0 12px var(--color-accent-glow)',
                        }}
                    >
                        <Radar className="w-4 h-4" />
                    </div>
                    <div className="min-w-0">
                        <div className="flex items-center gap-2 flex-wrap">
                            <h2 className="text-sm sm:text-base font-bold text-slate-900 dark:text-white tracking-tight">
                                {t('dashboard.watchtower.title', 'Session Watchtower')}
                            </h2>
                            <span
                                className={cn(
                                    'px-2 py-0.5 rounded-full text-[11px] font-bold tabular-nums border',
                                    attentionCount > 0
                                        ? 'bg-rose-500/15 text-rose-700 dark:text-rose-400 border-rose-500/30'
                                        : 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-400 border-emerald-500/30'
                                )}
                            >
                                {attentionCount > 0
                                    ? t('dashboard.watchtower.needs_attention_badge', {
                                          count: attentionCount,
                                          defaultValue: `${attentionCount} Need Attention`,
                                      })
                                    : t('dashboard.watchtower.all_clear_badge', 'All Clear')}
                            </span>
                            <span
                                className="px-2 py-0.5 rounded-full text-[11px] font-semibold tabular-nums border"
                                style={{
                                    backgroundColor: 'var(--color-badge-bg)',
                                    borderColor: 'var(--color-badge-border)',
                                    color: 'var(--color-badge-text)',
                                }}
                            >
                                {t('dashboard.watchtower.active_badge', {
                                    count: activeCount,
                                    defaultValue: `${activeCount} Active`,
                                })}
                            </span>
                        </div>
                        <p className="text-[11px] text-slate-500 dark:text-slate-400 truncate mt-0.5">
                            {t(
                                'dashboard.watchtower.subtitle',
                                'Detects quota-blocked, error-halted, and stalled conversations across IDE, Platform & CLI'
                            )}
                        </p>
                    </div>
                </div>

                {/* Controls */}
                <div className="flex items-center gap-2 flex-wrap shrink-0">
                    <div className="flex items-center rounded-xl p-0.5 bg-slate-100 dark:bg-white/5 border border-slate-200/80 dark:border-white/10">
                        {SOURCES.map((s) => {
                            const active = source === s.key;
                            return (
                                <button
                                    key={s.key}
                                    type="button"
                                    onClick={() => setSource(s.key)}
                                    className={cn(
                                        'px-2.5 py-1 text-[11px] font-semibold rounded-lg transition-colors cursor-pointer focus-visible:outline-none focus-visible:ring-2',
                                        active ? 'text-white shadow-xs' : 'text-slate-600 dark:text-slate-300 hover:text-slate-900 dark:hover:text-white'
                                    )}
                                    style={active ? { backgroundColor: 'var(--color-primary-btn)' } : undefined}
                                >
                                    {s.key === 'all' ? t('dashboard.watchtower.filter_all', 'All') : s.label}
                                </button>
                            );
                        })}
                    </div>

                    <div className="flex items-center rounded-xl p-0.5 bg-slate-100 dark:bg-white/5 border border-slate-200/80 dark:border-white/10">
                        {WINDOWS.map((w) => {
                            const active = hours === w.hours;
                            return (
                                <button
                                    key={w.label}
                                    type="button"
                                    onClick={() => setHours(w.hours)}
                                    className={cn(
                                        'px-2 py-1 text-[11px] font-semibold tabular-nums rounded-lg transition-colors cursor-pointer',
                                        active ? 'text-white' : 'text-slate-600 dark:text-slate-400 hover:text-slate-900 dark:hover:text-white'
                                    )}
                                    style={active ? { backgroundColor: 'var(--color-primary-btn)' } : undefined}
                                >
                                    {w.label}
                                </button>
                            );
                        })}
                    </div>

                    <button
                        type="button"
                        onClick={() => fetchReport()}
                        disabled={refreshing}
                        aria-label={t('common.refresh', 'Refresh')}
                        className="p-2 rounded-xl border border-slate-200/80 dark:border-white/10 bg-slate-100/70 dark:bg-white/5 text-slate-600 dark:text-slate-300 hover:bg-slate-200/70 dark:hover:bg-white/10 transition-colors cursor-pointer disabled:opacity-50"
                    >
                        <RefreshCw className={cn('w-3.5 h-3.5', refreshing && 'animate-spin motion-reduce:animate-none')} />
                    </button>
                </div>
            </div>

            {/* State 1: Loading */}
            {loading && !report && (
                <div className="space-y-2.5" aria-busy="true">
                    {[1, 2, 3].map((idx) => (
                        <div
                            key={idx}
                            className="h-16 rounded-xl bg-slate-100 dark:bg-white/5 animate-pulse motion-reduce:animate-none"
                        />
                    ))}
                </div>
            )}

            {/* State 2: Error */}
            {!loading && error && (
                <div className="flex items-center justify-between gap-3 rounded-xl border border-rose-500/30 bg-rose-500/10 px-4 py-3 text-xs text-rose-700 dark:text-rose-300">
                    <span>{t('dashboard.watchtower.scan_error', 'Could not scan conversation health right now.')}</span>
                    <button
                        type="button"
                        onClick={() => fetchReport()}
                        className="px-3 py-1 rounded-lg font-semibold bg-rose-500/20 hover:bg-rose-500/30 transition-colors cursor-pointer shrink-0"
                    >
                        {t('common.retry', 'Retry')}
                    </button>
                </div>
            )}

            {/* State 3: Empty / Healthy */}
            {!error && report && items.length === 0 && (
                <div className="flex items-center gap-3 rounded-xl border border-dashed border-slate-200 dark:border-white/10 bg-slate-50/70 dark:bg-white/[0.02] px-4 py-5 text-xs text-slate-600 dark:text-slate-300">
                    <CheckCircle2 className="w-4 h-4 text-emerald-500 shrink-0" />
                    <span>
                        {t(
                            'dashboard.watchtower.empty_healthy',
                            'All tracked projects in this window are healthy — zero halted or stalled sessions.'
                        )}
                    </span>
                </div>
            )}

            {/* State 4: Success List */}
            {!error && items.length > 0 && (
                <div className="space-y-2.5 max-h-[360px] overflow-y-auto pe-1">
                    {items.map((item) => {
                        const vis = stateVisuals(item);
                        const StatusIcon = vis.icon;
                        const isActiveOnly = item.health_state === 'active';
                        return (
                            <article
                                key={item.conversation_id}
                                className={cn(
                                    'rounded-xl p-3 border transition-colors duration-200',
                                    'bg-slate-50/80 dark:bg-white/[0.03] hover:bg-slate-100/70 dark:hover:bg-white/[0.06]',
                                    vis.border
                                )}
                            >
                                <div className="flex flex-col lg:flex-row lg:items-center justify-between gap-2.5">
                                    <div className="min-w-0 flex-1 space-y-1">
                                        <div className="flex items-center gap-2 flex-wrap">
                                            <span
                                                className={cn(
                                                    'inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[10px] font-bold uppercase tracking-wide border',
                                                    vis.badge
                                                )}
                                                style={
                                                    isActiveOnly
                                                        ? {
                                                              backgroundColor: 'var(--color-badge-bg)',
                                                              borderColor: 'var(--color-badge-border)',
                                                              color: 'var(--color-badge-text)',
                                                          }
                                                        : undefined
                                                }
                                            >
                                                <StatusIcon className="w-3 h-3" />
                                                {t(vis.labelKey, vis.labelDefault)}
                                            </span>
                                            <span className="text-xs font-extrabold text-slate-900 dark:text-white truncate">
                                                {item.project_name}
                                            </span>
                                            <span className="px-1.5 py-0.5 rounded text-[10px] font-bold uppercase bg-slate-200/80 dark:bg-white/10 text-slate-700 dark:text-slate-300">
                                                {item.source}
                                            </span>
                                            {item.subagent_name && (
                                                <span className="px-1.5 py-0.5 rounded text-[10px] font-mono bg-slate-200/60 dark:bg-white/5 text-slate-600 dark:text-slate-400">
                                                    {item.subagent_name}
                                                </span>
                                            )}
                                            {item.reset_in_text && (
                                                <span className="inline-flex items-center gap-1 text-[10px] font-bold tabular-nums text-amber-700 dark:text-amber-300">
                                                    <Clock className="w-3 h-3" />
                                                    {item.ready_to_resume
                                                        ? t('dashboard.watchtower.reset_passed', 'Reset passed')
                                                        : `${t('dashboard.watchtower.resets_in', 'Resets in')} ${item.reset_in_text}`}
                                                </span>
                                            )}
                                        </div>

                                        <div className="text-xs sm:text-[13px] font-semibold text-slate-800 dark:text-slate-100 truncate">
                                            {item.title}
                                        </div>

                                        <div className="flex items-center gap-2 text-[11px] text-slate-500 dark:text-slate-400 flex-wrap">
                                            <span className="truncate max-w-full">{item.reason}</span>
                                            <span className="opacity-40">•</span>
                                            <span className="tabular-nums">{item.step_count} steps</span>
                                            <span className="opacity-40">•</span>
                                            <span className="tabular-nums">{formatRelative(item.last_activity_ts)} ago</span>
                                            {item.account_email && (
                                                <>
                                                    <span className="opacity-40">•</span>
                                                    <span className="font-mono text-[10px]">{item.account_email.split('@')[0]}</span>
                                                </>
                                            )}
                                        </div>
                                    </div>

                                    {/* Quick Resume Actions */}
                                    <div className="flex items-center gap-1.5 shrink-0 flex-wrap">
                                        {item.workspace_path && (
                                            <button
                                                type="button"
                                                onClick={() => handleOpenProject(item)}
                                                className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg text-[11px] font-bold text-white transition-opacity hover:opacity-90 cursor-pointer"
                                                style={{ backgroundColor: 'var(--color-primary-btn)' }}
                                            >
                                                <ExternalLink className="w-3 h-3" />
                                                {t('dashboard.watchtower.open_project', 'Open Project')}
                                            </button>
                                        )}
                                        <button
                                            type="button"
                                            onClick={() =>
                                                handleCopy(
                                                    'continue',
                                                    t('dashboard.watchtower.copied_continue', 'Copied "continue" prompt')
                                                )
                                            }
                                            className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-[11px] font-semibold border transition-colors cursor-pointer bg-white/80 dark:bg-white/5 border-slate-200 dark:border-white/10 text-slate-700 dark:text-slate-200 hover:bg-slate-100 dark:hover:bg-white/10"
                                        >
                                            <Copy className="w-3 h-3" />
                                            {t('dashboard.watchtower.copy_continue', 'Copy "continue"')}
                                        </button>
                                        <button
                                            type="button"
                                            onClick={() =>
                                                handleCopy(
                                                    item.conversation_id,
                                                    t('dashboard.watchtower.copied_id', 'Conversation ID copied')
                                                )
                                            }
                                            title={item.conversation_id}
                                            className="inline-flex items-center gap-1 px-2 py-1.5 rounded-lg text-[11px] font-mono border transition-colors cursor-pointer bg-white/60 dark:bg-white/[0.03] border-slate-200/80 dark:border-white/10 text-slate-600 dark:text-slate-400 hover:text-slate-900 dark:hover:text-white"
                                        >
                                            {item.conversation_id.slice(0, 8)}
                                        </button>
                                    </div>
                                </div>
                            </article>
                        );
                    })}
                </div>
            )}
        </section>
    );
}
