/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
import { useState, useEffect, useCallback } from 'react';
import { useNavigate } from 'react-router-dom';
import { invoke } from '@tauri-apps/api/core';
import { FolderGit2, MessageSquare, Clock, RefreshCw, ChevronDown, ChevronUp, ExternalLink } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { useAccountStore } from '../../stores/useAccountStore';
import { useIdeSlotsStore } from '../../stores/useIdeSlotsStore';
import { selectBestAccountForSlot } from '../../utils/bestAccount';
import { showToast } from '../common/ToastContainer';

interface ProjectAccountTouch {
    email: string;
    last_seen_ts: number;
    ide_env: string;
}

interface ProjectConversationItem {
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

type TimeWindowHours = 4 | 12 | 24 | 168 | null;

const TIME_WINDOWS: { label: string; hours: TimeWindowHours }[] = [
    { label: '4H', hours: 4 },
    { label: '12H', hours: 12 },
    { label: '24H', hours: 24 },
    { label: '7D', hours: 168 },
    { label: 'All', hours: null },
];

function formatRelativeTime(tsSec: number): string {
    if (!tsSec) return '—';
    const diff = Math.max(0, Math.floor(Date.now() / 1000) - tsSec);
    if (diff < 60) return `${diff}s ago`;
    if (diff < 3600) return `${Math.floor(diff / 60)}m ago`;
    if (diff < 86400) return `${Math.floor(diff / 3600)}h ago`;
    return `${Math.floor(diff / 86400)}d ago`;
}

export default function ActiveProjectsCard() {
    const { t } = useTranslation();
    const navigate = useNavigate();
    const { accounts, currentAccount, activeTargetAccounts } = useAccountStore();
    const [hours, setHours] = useState<TimeWindowHours>(12);
    const [showAll, setShowAll] = useState(false);
    const [data, setData] = useState<ProjectActivitySummary | null>(null);
    const [loading, setLoading] = useState(false);
    const [error, setError] = useState<string | null>(null);

    const fetchActivity = useCallback(async () => {
        setLoading(true);
        setError(null);
        try {
            const res = await invoke<ProjectActivitySummary>('get_project_conversation_activity', {
                hours,
                limit: showAll ? null : 5,
            });
            setData(res);
        } catch (err) {
            setError(String(err));
        } finally {
            setLoading(false);
        }
    }, [hours, showAll]);

    useEffect(() => {
        fetchActivity();
    }, [fetchActivity]);

    return (
        <div className="bg-white/80 dark:bg-[#0d1214]/85 backdrop-blur-xl rounded-2xl p-4 sm:p-5 shadow-sm border border-slate-200/80 dark:border-white/10 hover:border-[var(--color-badge-border)] transition-all duration-200">
            <div className="flex flex-wrap items-center justify-between gap-2 mb-3">
                <div className="flex items-center gap-2 min-w-0">
                    <div
                        className="p-1.5 rounded-lg border shrink-0"
                        style={{
                            backgroundColor: 'var(--color-badge-bg)',
                            borderColor: 'var(--color-badge-border)',
                            color: 'var(--color-accent)',
                        }}
                    >
                        <FolderGit2 className="w-4 h-4" />
                    </div>
                    <div className="min-w-0">
                        <h3 className="text-sm font-bold text-gray-900 dark:text-base-content truncate">
                            {t('dashboard.active_projects_title', 'Active Projects & Conversations')}
                        </h3>
                        <p className="text-[11px] text-gray-500 dark:text-gray-400 truncate">
                            {data
                                ? `${data.total_projects} ${t('dashboard.projects_in_window', 'project(s) with conversations')}`
                                : t('dashboard.scanning_projects', 'Scanning conversation telemetry...')}
                        </p>
                    </div>
                </div>

                <div className="flex items-center gap-1.5">
                    <div className="flex items-center rounded-xl p-0.5 bg-slate-100 dark:bg-white/5 border border-slate-200/70 dark:border-white/10">
                        {TIME_WINDOWS.map((w) => {
                            const active = hours === w.hours;
                            return (
                                <button
                                    key={w.label}
                                    type="button"
                                    onClick={() => setHours(w.hours)}
                                    className="px-2 py-0.5 text-[11px] font-semibold rounded-md transition-all cursor-pointer"
                                    style={
                                        active
                                            ? {
                                                  backgroundColor: 'var(--color-primary-btn)',
                                                  color: '#ffffff',
                                              }
                                            : undefined
                                    }
                                >
                                    {w.label}
                                </button>
                            );
                        })}
                    </div>

                    <button
                        type="button"
                        onClick={fetchActivity}
                        disabled={loading}
                        className="p-1.5 rounded-xl border border-slate-200/70 dark:border-white/10 bg-slate-100/70 dark:bg-white/5 text-slate-500 hover:text-slate-700 dark:text-slate-400 dark:hover:text-slate-200 transition-colors cursor-pointer disabled:opacity-50"
                        title={t('common.refresh', 'Refresh')}
                    >
                        <RefreshCw className={`w-3.5 h-3.5 ${loading ? 'animate-spin' : ''}`} />
                    </button>
                </div>
            </div>

            {error && (
                <div className="text-xs text-red-500 bg-red-500/10 border border-red-500/20 rounded-lg px-3 py-2">
                    {error}
                </div>
            )}

            {!error && data && data.projects.length === 0 && (
                <div className="text-xs text-slate-500 dark:text-slate-400 py-5 text-center border border-dashed border-slate-200 dark:border-white/10 rounded-xl">
                    {t('dashboard.no_recent_projects', 'No conversations recorded in this time window.')}
                </div>
            )}

            {!error && data && data.projects.length > 0 && (
                <div className="space-y-2">
                    {data.projects.map((proj) => (
                        <div
                            key={proj.workspace_path}
                            className="flex flex-col sm:flex-row sm:items-center justify-between gap-2 p-3 rounded-xl border border-slate-200/60 dark:border-white/5 bg-slate-50/70 dark:bg-white/[0.02] hover:border-[var(--color-badge-border)] transition-colors"
                        >
                            <div className="min-w-0 flex-1">
                                <div className="flex items-center gap-2">
                                    <button
                                        type="button"
                                        onClick={() => navigate('/accounts', { state: { projectPath: proj.workspace_path } })}
                                        className="text-xs font-bold text-gray-900 dark:text-base-content truncate hover:underline cursor-pointer text-left"
                                        title={t('dashboard.filter_accounts_by_project', 'Click to filter Accounts by this project')}
                                    >
                                        {proj.project_name}
                                    </button>
                                    {(proj.sources || []).map((src) => (
                                        <span
                                            key={src}
                                            className="px-1.5 py-0.5 rounded text-[9px] font-bold uppercase bg-gray-200/80 dark:bg-base-300 text-gray-600 dark:text-gray-300 shrink-0"
                                        >
                                            {src}
                                        </span>
                                    ))}
                                    <span className="inline-flex items-center gap-1 text-[10px] text-gray-500 dark:text-gray-400 shrink-0">
                                        <MessageSquare className="w-3 h-3" />
                                        {proj.conversation_count}
                                    </span>
                                    <span className="inline-flex items-center gap-1 text-[10px] text-gray-400 shrink-0">
                                        <Clock className="w-3 h-3" />
                                        {formatRelativeTime(proj.last_activity_ts)}
                                    </span>
                                </div>
                                <div className="text-[11px] text-gray-500 dark:text-gray-400 truncate mt-0.5">
                                    {proj.latest_title} • <span className="font-mono text-[10px] opacity-80">{proj.workspace_path}</span>
                                </div>
                            </div>

                            <div className="flex flex-wrap items-center gap-1 shrink-0">
                                {proj.accounts.slice(0, 3).map((acc) => (
                                    <button
                                        type="button"
                                        key={`${proj.workspace_path}-${acc.email}`}
                                        onClick={() => navigate('/accounts', { state: { email: acc.email } })}
                                        className="px-2 py-0.5 rounded-md text-[10px] font-medium border hover:opacity-80 transition-opacity cursor-pointer"
                                        style={{
                                            backgroundColor: 'var(--color-badge-bg)',
                                            borderColor: 'var(--color-badge-border)',
                                            color: 'var(--color-accent)',
                                        }}
                                        title={`${acc.email} (${acc.ide_env}) • ${formatRelativeTime(acc.last_seen_ts)} — Click to filter`}
                                    >
                                        {acc.email.split('@')[0]} · {formatRelativeTime(acc.last_seen_ts)}
                                    </button>
                                ))}
                                <button
                                    type="button"
                                    onClick={async () => {
                                        const matchedAcc = selectBestAccountForSlot(accounts, {
                                            preferredEmail: proj.accounts[0]?.email,
                                            activeIdeAccountId: activeTargetAccounts?.ide,
                                            currentAccount,
                                        });

                                        if (!matchedAcc) {
                                            showToast(t('accounts.no_usable_account', 'No active account available'), 'error');
                                            return;
                                        }
                                        try {
                                            const slotInfo = await useIdeSlotsStore
                                                .getState()
                                                .launchSlot(matchedAcc.id, proj.workspace_path, null);
                                            if (slotInfo) {
                                                showToast(`Opened ${proj.project_name} in ${slotInfo.slot_id} (${matchedAcc.email})`, 'success');
                                            }
                                        } catch (err) {
                                            showToast(String(err), 'error');
                                        }
                                    }}
                                    className="px-2 py-0.5 rounded-md text-[10px] font-semibold text-white inline-flex items-center gap-1 cursor-pointer transition-opacity hover:opacity-90"
                                    style={{ backgroundColor: 'var(--color-primary-btn)' }}
                                    title={t('dashboard.open_in_isolated_slot', 'Open this project in an isolated IDE slot')}
                                >
                                    <ExternalLink className="w-3 h-3" />
                                    <span>{t('dashboard.open_slot', 'Open Slot')}</span>
                                </button>
                            </div>
                        </div>
                    ))}

                    {data.total_projects > 5 && (
                        <button
                            type="button"
                            onClick={() => setShowAll((v) => !v)}
                            className="w-full py-1.5 text-[11px] font-semibold flex items-center justify-center gap-1 rounded-lg border border-gray-200 dark:border-base-300 text-gray-600 dark:text-gray-300 hover:bg-gray-50 dark:hover:bg-base-200 transition-colors cursor-pointer"
                        >
                            {showAll ? (
                                <>
                                    <ChevronUp className="w-3.5 h-3.5" />
                                    <span>{t('dashboard.show_top_5', 'Show Top 5')}</span>
                                </>
                            ) : (
                                <>
                                    <ChevronDown className="w-3.5 h-3.5" />
                                    <span>{t('dashboard.show_all_projects', `Show All (${data.total_projects})`)}</span>
                                </>
                            )}
                        </button>
                    )}
                </div>
            )}
        </div>
    );
}
