/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
import { useState } from 'react';
import { useTranslation } from 'react-i18next';
import { FolderGit2, X, ChevronDown, Filter, ExternalLink } from 'lucide-react';
import { Account } from '../../types/account';
import { cn } from '../../utils/cn';
import { useIdeSlotsStore, ProjectConversationItem } from '../../stores/useIdeSlotsStore';

interface ActiveIsolatedSlotsBarProps {
    accounts: Account[];
    selectedProjectFilter: string | null;
    onSelectProjectFilter: (workspacePath: string | null) => void;
    onSelectAccountEmail: (email: string) => void;
    showProjectsPanel: boolean;
    onCloseProjectsPanel: () => void;
}

export function ActiveIsolatedSlotsBar({
    accounts,
    selectedProjectFilter,
    onSelectProjectFilter,
    onSelectAccountEmail,
    showProjectsPanel,
    onCloseProjectsPanel,
}: ActiveIsolatedSlotsBarProps) {
    const { t } = useTranslation();
    const { slots, projects, switchSlotAccount, closeSlot, launchSlot } = useIdeSlotsStore();
    const [openSlotDropdown, setOpenSlotDropdown] = useState<string | null>(null);

    const runningSlots = slots.filter((s) => s.is_running);
    const usableAccounts = accounts.filter((a) => !a.disabled && !a.validation_blocked);
    const selectedProjObj: ProjectConversationItem | undefined = selectedProjectFilter
        ? projects.find((p) => p.workspace_path === selectedProjectFilter)
        : undefined;

    if (runningSlots.length === 0 && !showProjectsPanel && !selectedProjectFilter) {
        return null;
    }

    return (
        <div className="space-y-2 mb-3">
            {/* Running Isolated Slots Strip */}
            {runningSlots.length > 0 && (
                <div className="flex flex-wrap items-center gap-2 px-3 py-2 rounded-xl border border-slate-200/80 dark:border-slate-800/80 bg-white/80 dark:bg-slate-900/60 backdrop-blur-sm">
                    <div className="flex items-center gap-1.5 text-[11px] font-bold text-slate-600 dark:text-slate-300 mr-1">
                        <FolderGit2 className="w-3.5 h-3.5" style={{ color: 'var(--color-accent)' }} />
                        <span>{t('accounts.active_isolated_slots', 'Isolated Slots')}:</span>
                    </div>

                    {runningSlots.map((slot) => {
                        const slotShort = slot.slot_id.replace('slot_', 'S');
                        const isDropdownOpen = openSlotDropdown === slot.slot_id;
                        return (
                            <div key={slot.slot_id} className="relative">
                                <div
                                    className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg border text-xs font-medium"
                                    style={{
                                        backgroundColor: 'var(--color-badge-bg)',
                                        borderColor: 'var(--color-badge-border)',
                                        color: 'var(--color-accent)',
                                    }}
                                >
                                    <span className="font-bold">{slotShort}</span>
                                    <span className="opacity-60">·</span>
                                    <button
                                        type="button"
                                        className="font-semibold hover:underline cursor-pointer max-w-[140px] truncate"
                                        title={slot.project_path || slot.project_name || ''}
                                        onClick={() => {
                                            if (slot.project_path) {
                                                onSelectProjectFilter(
                                                    selectedProjectFilter === slot.project_path ? null : slot.project_path
                                                );
                                            }
                                        }}
                                    >
                                        {slot.project_name || t('accounts.untitled_project', 'Workspace')}
                                    </button>
                                    <span className="opacity-60">·</span>
                                    <button
                                        type="button"
                                        onClick={() => setOpenSlotDropdown(isDropdownOpen ? null : slot.slot_id)}
                                        className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded bg-white/60 dark:bg-slate-900/60 text-[11px] font-mono hover:opacity-80 cursor-pointer"
                                        title={t('accounts.switch_slot_account_tip', 'Switch account for this running slot')}
                                    >
                                        <span className="max-w-[110px] truncate">{slot.email.split('@')[0]}</span>
                                        <ChevronDown className="w-3 h-3" />
                                    </button>
                                    <button
                                        type="button"
                                        onClick={() => closeSlot(slot.slot_id)}
                                        className="p-0.5 rounded hover:bg-rose-500/20 hover:text-rose-500 transition-colors cursor-pointer"
                                        title={t('accounts.close_slot', 'Close Slot')}
                                    >
                                        <X className="w-3 h-3" />
                                    </button>
                                </div>

                                {isDropdownOpen && (
                                    <div className="absolute left-0 top-full mt-1 z-50 w-60 rounded-xl bg-white dark:bg-[#0c121e] border border-slate-200 dark:border-slate-800 shadow-xl p-1.5 max-h-56 overflow-y-auto">
                                        <div className="px-2 py-1 text-[10px] font-semibold text-slate-400 border-b border-slate-100 dark:border-slate-800 mb-1">
                                            {t('accounts.assign_account_to_slot', `Assign Account to ${slotShort}`)}
                                        </div>
                                        {usableAccounts.map((acc) => {
                                            const activeHere = acc.id === slot.account_id;
                                            return (
                                                <button
                                                    key={acc.id}
                                                    type="button"
                                                    disabled={activeHere}
                                                    onClick={async () => {
                                                        setOpenSlotDropdown(null);
                                                        await switchSlotAccount(slot.slot_id, acc.id);
                                                    }}
                                                    className={cn(
                                                        'w-full text-left px-2 py-1.5 rounded-lg text-xs truncate transition-colors',
                                                        activeHere
                                                            ? 'font-bold opacity-70 cursor-default'
                                                            : 'hover:bg-slate-100 dark:hover:bg-slate-800 cursor-pointer text-slate-700 dark:text-slate-200'
                                                    )}
                                                    style={activeHere ? { color: 'var(--color-accent)' } : undefined}
                                                >
                                                    {acc.email}
                                                </button>
                                            );
                                        })}
                                    </div>
                                )}
                            </div>
                        );
                    })}
                </div>
            )}

            {/* Active Project Filter Chip */}
            {selectedProjectFilter && (
                <div className="flex items-center gap-2 px-3 py-1.5 rounded-lg border text-xs"
                    style={{
                        backgroundColor: 'var(--color-badge-bg)',
                        borderColor: 'var(--color-badge-border)',
                        color: 'var(--color-accent)',
                    }}
                >
                    <Filter className="w-3.5 h-3.5 shrink-0" />
                    <span className="font-semibold">
                        {t('accounts.filtered_by_project', 'Project Filter')}: {selectedProjObj?.project_name || selectedProjectFilter}
                    </span>
                    <button
                        type="button"
                        onClick={() => onSelectProjectFilter(null)}
                        className="ml-auto inline-flex items-center gap-1 px-1.5 py-0.5 rounded hover:bg-black/10 dark:hover:bg-white/10 cursor-pointer text-[11px]"
                    >
                        <X className="w-3 h-3" />
                        <span>{t('common.clear', 'Clear')}</span>
                    </button>
                </div>
            )}

            {/* Collapsible Active Projects Panel inside Accounts */}
            {showProjectsPanel && (
                <div className="p-3 rounded-xl border border-slate-200/80 dark:border-slate-800/80 bg-white/90 dark:bg-slate-900/70 backdrop-blur-sm space-y-2">
                    <div className="flex items-center justify-between">
                        <div className="flex items-center gap-2 text-xs font-bold text-slate-700 dark:text-slate-200">
                            <FolderGit2 className="w-4 h-4" style={{ color: 'var(--color-accent)' }} />
                            <span>{t('accounts.active_projects_panel', 'Active Projects (Click project or account to filter)')}</span>
                        </div>
                        <button
                            type="button"
                            onClick={onCloseProjectsPanel}
                            className="p-1 rounded-lg text-slate-400 hover:text-slate-600 dark:hover:text-slate-200 cursor-pointer"
                        >
                            <X className="w-3.5 h-3.5" />
                        </button>
                    </div>

                    {projects.length === 0 ? (
                        <div className="text-xs text-slate-500 dark:text-slate-400 py-2">
                            {t('dashboard.no_recent_projects', 'No conversations recorded in this time window.')}
                        </div>
                    ) : (
                        <div className="grid grid-cols-1 md:grid-cols-2 gap-2 max-h-64 overflow-y-auto pr-1">
                            {projects.slice(0, 12).map((proj) => {
                                const isFiltered = selectedProjectFilter === proj.workspace_path;
                                const normProj = proj.workspace_path.replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase();
                                const activeSlot = runningSlots.find(
                                    (s) => (s.project_path || '').replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase() === normProj
                                );
                                const isHighlighted = isFiltered || Boolean(activeSlot);
                                return (
                                    <div
                                        key={proj.workspace_path}
                                        className={cn(
                                            'flex flex-col justify-between gap-2 p-2.5 rounded-xl border transition-all',
                                            isHighlighted
                                                ? 'border-current'
                                                : 'border-slate-200/70 dark:border-slate-800 bg-slate-50/60 dark:bg-slate-800/40 hover:border-slate-300 dark:hover:border-slate-700 hover:bg-white/80 dark:hover:bg-slate-800/60'
                                        )}
                                        style={isHighlighted ? {
                                            backgroundColor: 'var(--color-badge-bg)',
                                            borderColor: 'var(--color-badge-border)',
                                        } : undefined}
                                    >
                                        <div className="flex items-center justify-between gap-2 min-w-0">
                                            <button
                                                type="button"
                                                dir="auto"
                                                onClick={() => onSelectProjectFilter(isFiltered ? null : proj.workspace_path)}
                                                className="text-xs font-bold text-slate-900 dark:text-slate-100 hover:underline truncate text-left cursor-pointer min-w-0 flex-1"
                                                title={proj.workspace_path}
                                            >
                                                {proj.project_name}
                                            </button>
                                            <div className="flex items-center gap-1 shrink-0">
                                                {(proj.sources || []).map((src) => (
                                                    <span
                                                        key={src}
                                                        className="px-1.5 py-0.5 rounded-md text-[9px] font-semibold uppercase tracking-wide bg-slate-200/70 dark:bg-slate-700/60 text-slate-600 dark:text-slate-300"
                                                    >
                                                        {src}
                                                    </span>
                                                ))}
                                                <button
                                                    type="button"
                                                    onClick={async () => {
                                                        const preferred = proj.accounts[0]?.email;
                                                        const acc =
                                                            (preferred && usableAccounts.find((a) => a.email.toLowerCase() === preferred.toLowerCase())) ||
                                                            usableAccounts[0];
                                                        if (acc) {
                                                            await launchSlot(acc.id, proj.workspace_path, null);
                                                        }
                                                    }}
                                                    className={cn(
                                                        'relative inline-flex items-center gap-1 p-1.5 rounded-lg border transition-all cursor-pointer',
                                                        activeSlot
                                                            ? 'font-bold'
                                                            : 'border-slate-200/80 dark:border-slate-700/80 bg-white/80 dark:bg-slate-900/60 text-slate-600 dark:text-slate-300 hover:text-[var(--color-accent)] hover:border-[var(--color-badge-border)]'
                                                    )}
                                                    style={activeSlot ? {
                                                        backgroundColor: 'rgba(var(--color-accent-rgb), 0.18)',
                                                        borderColor: 'var(--color-badge-border)',
                                                        color: 'var(--color-accent)',
                                                        boxShadow: '0 0 10px var(--color-accent-glow)',
                                                    } : undefined}
                                                    title={
                                                        activeSlot
                                                            ? `${activeSlot.slot_id.replace('slot_', 'S')} Active (${activeSlot.email})`
                                                            : t('dashboard.open_in_isolated_slot', 'Open this project in an isolated IDE slot')
                                                    }
                                                >
                                                    {activeSlot && (
                                                        <span className="absolute -top-0.5 -right-0.5 flex h-2 w-2 z-10 pointer-events-none">
                                                            <span className="animate-ping absolute inline-flex h-full w-full rounded-full opacity-80" style={{ backgroundColor: 'var(--color-accent)' }}></span>
                                                            <span className="relative inline-flex rounded-full h-2 w-2 ring-1 ring-white dark:ring-slate-900" style={{ backgroundColor: 'var(--color-accent)', boxShadow: '0 0 6px var(--color-accent)' }}></span>
                                                        </span>
                                                    )}
                                                    <ExternalLink className="w-3 h-3 shrink-0" />
                                                    {activeSlot && (
                                                        <span className="text-[9px] font-bold leading-none">
                                                            {activeSlot.slot_id.replace('slot_', 'S')}
                                                        </span>
                                                    )}
                                                </button>
                                            </div>
                                        </div>
                                        <div className="flex items-center justify-between gap-2 min-h-[20px]">
                                            <div className="flex flex-wrap gap-1 min-w-0">
                                                {proj.accounts.slice(0, 4).map((acc) => (
                                                    <button
                                                        key={acc.email}
                                                        type="button"
                                                        onClick={() => onSelectAccountEmail(acc.email)}
                                                        className="px-1.5 py-0.5 rounded-md text-[10px] font-medium border hover:opacity-80 cursor-pointer"
                                                        style={{
                                                            backgroundColor: 'var(--color-badge-bg)',
                                                            borderColor: 'var(--color-badge-border)',
                                                            color: 'var(--color-accent)',
                                                        }}
                                                        title={`${acc.email} (${acc.ide_env})`}
                                                    >
                                                        {acc.email.split('@')[0]}
                                                    </button>
                                                ))}
                                            </div>
                                            {proj.conversation_count > 0 && (
                                                <span className="text-[10px] text-slate-400 dark:text-slate-500 shrink-0 tabular-nums">
                                                    {proj.conversation_count} {t('dashboard.chats_short', 'chats')}
                                                </span>
                                            )}
                                        </div>
                                    </div>
                                );
                            })}
                        </div>
                    )}
                </div>
            )}
        </div>
    );
}
