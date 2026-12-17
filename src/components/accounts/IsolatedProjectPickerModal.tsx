/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
import { useState, useEffect, useCallback, useMemo } from 'react';
import { createPortal } from 'react-dom';
import { invoke } from '@tauri-apps/api/core';
import { open as openDialog } from '@tauri-apps/plugin-dialog';
import { useTranslation } from 'react-i18next';
import {
    AppWindow,
    FolderGit2,
    FolderOpen,
    Clock,
    Search,
    RefreshCw,
    X,
    AlertCircle,
    Loader2,
    ArrowUpRight,
} from 'lucide-react';
import { Account } from '../../types/account';
import { useIdeSlotsStore } from '../../stores/useIdeSlotsStore';
import { cn } from '../../utils/cn';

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
    accounts?: ProjectAccountTouch[];
}

interface ProjectActivitySummary {
    total_projects: number;
    projects: ProjectConversationItem[];
}

interface IsolatedProjectPickerModalProps {
    isOpen: boolean;
    account: Account;
    onClose: () => void;
}

function formatRelativeTime(tsSec: number): string {
    if (!tsSec) return '—';
    const diff = Math.max(0, Math.floor(Date.now() / 1000) - tsSec);
    if (diff < 60) return `${diff}s`;
    if (diff < 3600) return `${Math.floor(diff / 60)}m`;
    if (diff < 86400) return `${Math.floor(diff / 3600)}h`;
    return `${Math.floor(diff / 86400)}d`;
}

export function IsolatedProjectPickerModal({
    isOpen,
    account,
    onClose,
}: IsolatedProjectPickerModalProps) {
    const { t } = useTranslation();
    const { slots, launchSlot } = useIdeSlotsStore();

    const [projects, setProjects] = useState<ProjectConversationItem[]>([]);
    const [loading, setLoading] = useState(false);
    const [error, setError] = useState<string | null>(null);
    const [searchQuery, setSearchQuery] = useState('');
    const [launchingPath, setLaunchingPath] = useState<string | null>(null);

    const fetchRecentProjects = useCallback(async () => {
        setLoading(true);
        setError(null);
        try {
            const res = await invoke<ProjectActivitySummary>('get_project_conversation_activity', {
                hours: null,
                limit: 20,
            });
            const sorted = [...(res?.projects || [])].sort(
                (a, b) => (b.last_activity_ts || 0) - (a.last_activity_ts || 0)
            );
            setProjects(sorted);
        } catch (err) {
            setError(String(err));
        } finally {
            setLoading(false);
        }
    }, []);

    useEffect(() => {
        if (!isOpen) return;
        setSearchQuery('');
        setLaunchingPath(null);
        void fetchRecentProjects();

        const handleKeyDown = (e: KeyboardEvent) => {
            if (e.key === 'Escape') {
                onClose();
            }
        };
        window.addEventListener('keydown', handleKeyDown);
        return () => window.removeEventListener('keydown', handleKeyDown);
    }, [isOpen, fetchRecentProjects, onClose]);

    const { accountProjects, otherProjects } = useMemo(() => {
        const q = searchQuery.trim().toLowerCase();
        const matches = (p: ProjectConversationItem) =>
            !q ||
            p.project_name.toLowerCase().includes(q) ||
            p.workspace_path.toLowerCase().includes(q) ||
            (p.latest_title && p.latest_title.toLowerCase().includes(q));

        const targetEmail = account.email.toLowerCase();
        const mine: { project: ProjectConversationItem; touch: ProjectAccountTouch }[] = [];
        const rest: ProjectConversationItem[] = [];

        for (const p of projects) {
            if (!matches(p)) continue;
            const touch = p.accounts?.find((a) => a.email.toLowerCase() === targetEmail);
            if (touch) {
                mine.push({ project: p, touch });
            } else {
                rest.push(p);
            }
        }

        mine.sort((a, b) => (b.touch.last_seen_ts || 0) - (a.touch.last_seen_ts || 0));
        return { accountProjects: mine, otherProjects: rest };
    }, [projects, searchQuery, account.email]);

    const handleLaunchPath = async (workspacePath: string) => {
        if (launchingPath) return;
        setLaunchingPath(workspacePath);
        try {
            await launchSlot(account.id, workspacePath, null);
            onClose();
        } finally {
            setLaunchingPath(null);
        }
    };

    const handleBrowseFolder = async () => {
        const selected = await openDialog({
            directory: true,
            multiple: false,
            title: t('accounts.select_project_folder', 'Select Project Folder for Isolated IDE'),
        });
        if (typeof selected === 'string' && selected) {
            await handleLaunchPath(selected);
        }
    };

    if (!isOpen) return null;

    const runningSlots = slots.filter((s) => s.is_running);

    const renderProjectRow = (project: ProjectConversationItem, touch?: ProjectAccountTouch) => {
        const isLaunching = launchingPath === project.workspace_path;
        const activeSlot = runningSlots.find(
            (s) =>
                s.project_path &&
                s.project_path.toLowerCase() === project.workspace_path.toLowerCase()
        );
        const displayTs = touch?.last_seen_ts || project.last_activity_ts;

        return (
            <button
                key={project.workspace_path}
                type="button"
                disabled={Boolean(launchingPath)}
                onClick={() => void handleLaunchPath(project.workspace_path)}
                className={cn(
                    'w-full flex items-center justify-between gap-3 p-2.5 rounded-xl border text-left transition-all cursor-pointer group focus:outline-none focus-visible:ring-2 focus-visible:ring-[var(--color-accent)]',
                    touch
                        ? 'bg-white dark:bg-slate-900/70 hover:shadow-sm'
                        : 'border-slate-200/80 dark:border-slate-800/80 bg-slate-50/60 dark:bg-slate-900/40 hover:bg-white dark:hover:bg-slate-800/70 hover:shadow-sm',
                    launchingPath && !isLaunching && 'opacity-50 cursor-not-allowed'
                )}
                style={touch ? { borderColor: 'var(--color-badge-border)' } : undefined}
            >
                <div className="flex items-start gap-2.5 min-w-0 flex-1">
                    <div
                        className="p-1.5 rounded-lg border shrink-0 mt-0.5"
                        style={{
                            backgroundColor: 'var(--color-badge-bg)',
                            borderColor: 'var(--color-badge-border)',
                            color: 'var(--color-accent)',
                        }}
                    >
                        {isLaunching ? (
                            <Loader2 className="w-3.5 h-3.5 animate-spin" />
                        ) : (
                            <FolderGit2 className="w-3.5 h-3.5" />
                        )}
                    </div>
                    <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-1.5 min-w-0 flex-wrap">
                            <span className="text-xs font-bold text-slate-900 dark:text-slate-100 truncate">
                                {project.project_name}
                            </span>
                            {touch && (
                                <span
                                    className="px-1.5 py-0.5 rounded text-[9px] font-bold border shrink-0"
                                    style={{
                                        backgroundColor: 'var(--color-badge-bg)',
                                        borderColor: 'var(--color-badge-border)',
                                        color: 'var(--color-accent)',
                                    }}
                                >
                                    {t('accounts.used_ago', 'Used {{time}} ago', {
                                        time: formatRelativeTime(touch.last_seen_ts),
                                    })}
                                </span>
                            )}
                            {activeSlot && (
                                <span
                                    className="px-1.5 py-0.5 rounded text-[9px] font-bold border shrink-0"
                                    style={{
                                        backgroundColor: 'var(--color-badge-bg)',
                                        borderColor: 'var(--color-badge-border)',
                                        color: 'var(--color-accent)',
                                    }}
                                >
                                    {activeSlot.slot_id.replace('slot_', 'S')}
                                </span>
                            )}
                        </div>
                        <div className="text-[10px] text-slate-500 dark:text-slate-400 font-mono truncate mt-0.5">
                            {project.workspace_path}
                        </div>
                    </div>
                </div>

                <div className="flex items-center gap-2 shrink-0">
                    <span className="inline-flex items-center gap-1 text-[10px] font-medium text-slate-400 dark:text-slate-500">
                        <Clock className="w-3 h-3" />
                        {formatRelativeTime(displayTs)}
                    </span>
                    <ArrowUpRight
                        className="w-3.5 h-3.5 opacity-0 group-hover:opacity-100 transition-opacity"
                        style={{ color: 'var(--color-accent)' }}
                    />
                </div>
            </button>
        );
    };

    return createPortal(
        <div
            className="modal modal-open z-[120]"
            role="dialog"
            aria-modal="true"
            aria-labelledby="isolated-project-picker-title"
        >
            <div data-tauri-drag-region className="fixed top-0 left-0 right-0 h-8 z-[130]" />

            <div
                className="modal-box relative max-w-lg w-full bg-white dark:bg-[#0c121e] border border-slate-200 dark:border-slate-800 shadow-2xl rounded-2xl p-0 overflow-hidden animate-in fade-in zoom-in-95 duration-150"
                onClick={(e) => e.stopPropagation()}
            >
                {/* Header */}
                <div className="px-5 py-4 border-b border-slate-100 dark:border-slate-800/80 flex items-center justify-between gap-3">
                    <div className="flex items-center gap-2.5 min-w-0">
                        <div
                            className="p-2 rounded-xl border shrink-0"
                            style={{
                                backgroundColor: 'var(--color-badge-bg)',
                                borderColor: 'var(--color-badge-border)',
                                color: 'var(--color-accent)',
                            }}
                        >
                            <AppWindow className="w-4 h-4" />
                        </div>
                        <div className="min-w-0">
                            <h3
                                id="isolated-project-picker-title"
                                className="text-sm font-bold text-slate-900 dark:text-slate-100 truncate"
                            >
                                {t('accounts.isolated_picker_title', 'Open Project in Isolated IDE')}
                            </h3>
                            <p className="text-[11px] text-slate-500 dark:text-slate-400 font-mono truncate">
                                {account.email}
                            </p>
                        </div>
                    </div>

                    <button
                        type="button"
                        onClick={onClose}
                        aria-label={t('common.close', 'Close')}
                        className="p-1.5 rounded-lg text-slate-400 hover:text-slate-700 dark:hover:text-slate-200 hover:bg-slate-100 dark:hover:bg-slate-800 transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-[var(--color-accent)] cursor-pointer shrink-0"
                    >
                        <X className="w-4 h-4" />
                    </button>
                </div>

                {/* Body */}
                <div className="p-4 space-y-3">
                    {/* Search + Browse row */}
                    <div className="flex items-center gap-2">
                        <div className="relative flex-1 min-w-0">
                            <Search className="w-3.5 h-3.5 text-slate-400 absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none" />
                            <input
                                type="text"
                                value={searchQuery}
                                onChange={(e) => setSearchQuery(e.target.value)}
                                placeholder={t('accounts.search_recent_projects', 'Filter recent projects...')}
                                className="w-full pl-8 pr-3 py-2 text-xs rounded-xl bg-slate-50 dark:bg-slate-900/70 border border-slate-200 dark:border-slate-800 text-slate-800 dark:text-slate-200 placeholder:text-slate-400 focus:outline-none focus-visible:ring-2 focus-visible:ring-[var(--color-accent)]"
                            />
                        </div>

                        <button
                            type="button"
                            onClick={handleBrowseFolder}
                            disabled={Boolean(launchingPath)}
                            className="inline-flex items-center gap-1.5 px-3 py-2 text-xs font-bold text-white rounded-xl shadow-sm transition-all active:scale-95 focus:outline-none focus-visible:ring-2 focus-visible:ring-offset-2 focus-visible:ring-[var(--color-accent)] cursor-pointer shrink-0 disabled:opacity-60"
                            style={{
                                backgroundColor: 'var(--color-primary-btn)',
                            }}
                            onMouseEnter={(e) => {
                                e.currentTarget.style.backgroundColor = 'var(--color-primary-btn-hover)';
                            }}
                            onMouseLeave={(e) => {
                                e.currentTarget.style.backgroundColor = 'var(--color-primary-btn)';
                            }}
                        >
                            <FolderOpen className="w-3.5 h-3.5" />
                            <span>{t('accounts.browse_folder_btn', 'Browse Folder')}</span>
                        </button>
                    </div>

                    {/* Section Header */}
                    <div className="flex items-center justify-between px-1">
                        <span className="text-[11px] font-semibold uppercase tracking-wider text-slate-400 dark:text-slate-500">
                            {t('accounts.recent_projects_sorted', 'Recent Projects (Sorted by Last Edit)')}
                        </span>
                        <button
                            type="button"
                            onClick={() => void fetchRecentProjects()}
                            disabled={loading}
                            className="inline-flex items-center gap-1 text-[11px] text-slate-400 hover:text-slate-700 dark:hover:text-slate-200 transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-[var(--color-accent)] rounded px-1 cursor-pointer"
                            title={t('common.refresh', 'Refresh')}
                        >
                            <RefreshCw className={cn('w-3 h-3', loading && 'animate-spin')} />
                        </button>
                    </div>

                    {/* 4-State List: Loading / Error / Empty / Success */}
                    {loading ? (
                        <div className="space-y-2 py-1">
                            {[0, 1, 2, 3].map((i) => (
                                <div
                                    key={i}
                                    className="h-14 rounded-xl bg-slate-100 dark:bg-slate-800/60 animate-pulse"
                                />
                            ))}
                        </div>
                    ) : error ? (
                        <div className="p-4 rounded-xl border border-rose-200 dark:border-rose-900/50 bg-rose-50/70 dark:bg-rose-950/30 flex items-center justify-between gap-3">
                            <div className="flex items-center gap-2 text-xs text-rose-700 dark:text-rose-300 min-w-0">
                                <AlertCircle className="w-4 h-4 shrink-0" />
                                <span className="truncate">{t('accounts.recent_projects_error', 'Could not load recent projects')}</span>
                            </div>
                            <button
                                type="button"
                                onClick={() => void fetchRecentProjects()}
                                className="px-2.5 py-1 text-xs font-semibold rounded-lg bg-rose-600 hover:bg-rose-700 text-white transition-colors shrink-0 cursor-pointer"
                            >
                                {t('common.retry', 'Retry')}
                            </button>
                        </div>
                    ) : accountProjects.length === 0 && otherProjects.length === 0 ? (
                        <div className="py-8 px-4 text-center rounded-xl border border-dashed border-slate-200 dark:border-slate-800 bg-slate-50/50 dark:bg-slate-900/30">
                            <FolderGit2 className="w-7 h-7 mx-auto mb-2 text-slate-400" />
                            <p className="text-xs font-semibold text-slate-700 dark:text-slate-300">
                                {searchQuery.trim()
                                    ? t('accounts.no_matching_projects', 'No matching projects found')
                                    : t('accounts.no_recent_projects', 'No recent projects detected yet')}
                            </p>
                            <p className="text-[11px] text-slate-500 dark:text-slate-400 mt-1">
                                {t('accounts.no_recent_projects_hint', 'Use "Browse Folder" above to open any project folder.')}
                            </p>
                        </div>
                    ) : (
                        <div className="max-h-72 overflow-y-auto space-y-2.5 pr-0.5">
                            {accountProjects.length > 0 && (
                                <div className="space-y-1.5">
                                    <div
                                        className="px-1 text-[10px] font-bold uppercase tracking-wider"
                                        style={{ color: 'var(--color-accent)' }}
                                    >
                                        {t('accounts.used_by_this_account', 'Used by this account')}
                                    </div>
                                    {accountProjects.map(({ project, touch }) => renderProjectRow(project, touch))}
                                </div>
                            )}
                            {otherProjects.length > 0 && (
                                <div className="space-y-1.5">
                                    {accountProjects.length > 0 && (
                                        <div className="px-1 pt-1 text-[10px] font-semibold uppercase tracking-wider text-slate-400 dark:text-slate-500">
                                            {t('accounts.all_recent_projects', 'Other Recent Projects')}
                                        </div>
                                    )}
                                    {otherProjects.map((project) => renderProjectRow(project))}
                                </div>
                            )}
                        </div>
                    )}
                </div>
            </div>

            <div
                className="modal-backdrop bg-black/45 backdrop-blur-sm fixed inset-0 z-[-1]"
                onClick={onClose}
            />
        </div>,
        document.body
    );
}
