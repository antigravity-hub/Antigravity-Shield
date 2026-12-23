/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
import { useEffect, useState, useCallback } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { AlertTriangle, RotateCcw, Loader2, X } from 'lucide-react';
import { showToast } from '../common/ToastContainer';

interface IdeHubHealth {
    giving_up_detected: boolean;
    daemon_running: boolean;
    last_error?: string | null;
    last_port?: number | null;
}

interface IdeHubRecoveryResult {
    killed_daemons: number;
    removed_hub_files: number;
}

export function IdeHubRecoveryBanner() {
    const [health, setHealth] = useState<IdeHubHealth | null>(null);
    const [dismissed, setDismissed] = useState(false);
    const [recovering, setRecovering] = useState(false);

    const checkHealth = useCallback(async () => {
        try {
            const res = await invoke<IdeHubHealth>('check_ide_hub_health');
            setHealth(res);
            if (!res.giving_up_detected) {
                setDismissed(false);
            }
        } catch {
            // Silently ignore in non-Tauri preview or transient IPC error
        }
    }, []);

    useEffect(() => {
        void checkHealth();
        const timer = window.setInterval(() => {
            void checkHealth();
        }, 30_000);
        return () => window.clearInterval(timer);
    }, [checkHealth]);

    const handleRecover = async () => {
        if (recovering) return;
        setRecovering(true);
        try {
            const res = await invoke<IdeHubRecoveryResult>('recover_ide_hub');
            showToast(
                `IDE Hub recovered (stopped ${res.killed_daemons} daemon(s), cleared ${res.removed_hub_files} stale hub file(s)). Reload one IDE window first, or use Isolated Slots for heavy projects.`,
                'success'
            );
            setDismissed(true);
            setTimeout(() => {
                void checkHealth();
            }, 1500);
        } catch (err) {
            showToast(`Failed to recover IDE hub: ${String(err)}`, 'error');
        } finally {
            setRecovering(false);
        }
    };

    if (!health?.giving_up_detected || dismissed) {
        return null;
    }

    return (
        <div
            className="mb-3 flex flex-wrap items-center justify-between gap-2.5 rounded-xl border px-3.5 py-2.5 text-xs shadow-xs"
            style={{
                backgroundColor: 'var(--color-badge-bg)',
                borderColor: 'var(--color-badge-border)',
            }}
        >
            <div className="flex items-center gap-2.5 min-w-0">
                <AlertTriangle className="w-4 h-4 shrink-0 text-amber-500" />
                <div className="min-w-0">
                    <div className="font-semibold text-slate-900 dark:text-slate-100">
                        IDE Hub watchdog stopped retrying
                        {health.last_port ? ` (port ${health.last_port})` : ''}
                    </div>
                    <div className="text-[11px] text-slate-600 dark:text-slate-400 truncate">
                        Multiple windows contended on the shared IDE hub. Recover cleanly, reload one window first, or use Isolated Slots.
                    </div>
                </div>
            </div>

            <div className="flex items-center gap-1.5 shrink-0">
                <button
                    type="button"
                    onClick={handleRecover}
                    disabled={recovering}
                    className="inline-flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-[11px] font-semibold text-white transition-opacity hover:opacity-90 disabled:opacity-60 cursor-pointer"
                    style={{ backgroundColor: 'var(--color-primary-btn)' }}
                >
                    {recovering ? (
                        <Loader2 className="w-3.5 h-3.5 animate-spin" />
                    ) : (
                        <RotateCcw className="w-3.5 h-3.5" />
                    )}
                    <span>{recovering ? 'Recovering...' : 'Recover IDE Hub'}</span>
                </button>
                <button
                    type="button"
                    onClick={() => setDismissed(true)}
                    className="p-1.5 rounded-lg text-slate-500 hover:bg-slate-200/60 dark:hover:bg-slate-800/60 transition-colors cursor-pointer"
                    aria-label="Dismiss IDE hub recovery notice"
                >
                    <X className="w-3.5 h-3.5" />
                </button>
            </div>
        </div>
    );
}
