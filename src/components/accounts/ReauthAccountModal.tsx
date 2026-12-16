/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
import { useState, useEffect, useRef } from 'react';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';
import { listen } from '@tauri-apps/api/event';
import { KeyRound, Globe, Copy, Check, Loader2, CheckCircle2, XCircle, X } from 'lucide-react';
import { useIdeSlotsStore } from '../../stores/useIdeSlotsStore';
import { useAccountStore } from '../../stores/useAccountStore';
import { request as invoke } from '../../utils/request';
import { isTauri } from '../../utils/env';
import { copyToClipboard } from '../../utils/clipboard';

type ReauthStatus = 'idle' | 'loading' | 'success' | 'error';

export function ReauthAccountModal() {
    const { t } = useTranslation();
    const { reauthRequired, clearReauthRequired, launchSlot } = useIdeSlotsStore();
    const { startOAuthLogin, completeOAuthLogin, cancelOAuthLogin } = useAccountStore();

    const [oauthUrl, setOauthUrl] = useState('');
    const [copied, setCopied] = useState(false);
    const [status, setStatus] = useState<ReauthStatus>('idle');
    const [errorMessage, setErrorMessage] = useState('');
    const isBusyRef = useRef(false);

    const handleClose = async () => {
        if (status === 'loading') return;
        try {
            await cancelOAuthLogin();
        } catch {
            // ignore cancel errors if not active
        }
        setOauthUrl('');
        setCopied(false);
        setStatus('idle');
        setErrorMessage('');
        clearReauthRequired();
    };

    const handleCopyLink = async () => {
        if (!oauthUrl) return;
        const ok = await copyToClipboard(oauthUrl);
        if (ok) {
            setCopied(true);
            setTimeout(() => setCopied(false), 2000);
        }
    };

    const handleStartSignIn = async () => {
        if (isBusyRef.current) return;
        isBusyRef.current = true;
        setStatus('loading');
        setErrorMessage('');
        try {
            await startOAuthLogin();
            setStatus('success');
            const pending = reauthRequired;
            setTimeout(async () => {
                clearReauthRequired();
                setStatus('idle');
                setOauthUrl('');
                if (pending?.projectPath) {
                    await launchSlot(pending.accountId, pending.projectPath, pending.slotId ?? null);
                }
            }, 900);
        } catch (err) {
            setStatus('error');
            setErrorMessage(String(err));
        } finally {
            isBusyRef.current = false;
        }
    };

    useEffect(() => {
        if (!reauthRequired || !isTauri()) return;
        let cancelled = false;
        setStatus('idle');
        setErrorMessage('');
        setCopied(false);

        invoke<string>('prepare_oauth_url')
            .then((url) => {
                if (!cancelled && typeof url === 'string') {
                    setOauthUrl(url);
                }
            })
            .catch(() => {
                // oauth-url-generated event will still populate if emitted
            });

        let unlistenUrl: (() => void) | undefined;
        let unlistenCb: (() => void) | undefined;

        listen<string>('oauth-url-generated', (ev) => {
            if (!cancelled && typeof ev.payload === 'string') {
                setOauthUrl(ev.payload);
            }
        }).then((fn) => {
            unlistenUrl = fn;
        });

        listen('oauth-callback-received', async () => {
            if (cancelled || isBusyRef.current) return;
            isBusyRef.current = true;
            setStatus('loading');
            setErrorMessage('');
            try {
                await completeOAuthLogin();
                if (cancelled) return;
                setStatus('success');
                const pending = reauthRequired;
                setTimeout(async () => {
                    clearReauthRequired();
                    setStatus('idle');
                    setOauthUrl('');
                    if (pending?.projectPath) {
                        await launchSlot(pending.accountId, pending.projectPath, pending.slotId ?? null);
                    }
                }, 900);
            } catch (err) {
                if (!cancelled) {
                    setStatus('error');
                    setErrorMessage(String(err));
                }
            } finally {
                isBusyRef.current = false;
            }
        }).then((fn) => {
            unlistenCb = fn;
        });

        return () => {
            cancelled = true;
            if (unlistenUrl) unlistenUrl();
            if (unlistenCb) unlistenCb();
        };
    }, [reauthRequired, completeOAuthLogin, clearReauthRequired, launchSlot]);

    if (!reauthRequired) return null;

    return createPortal(
        <div
            className="fixed inset-0 z-[100] flex items-center justify-center bg-black/50 backdrop-blur-sm p-4"
            onClick={handleClose}
        >
            <div
                className="w-full max-w-md rounded-2xl bg-white dark:bg-[#0f1623] border border-slate-200 dark:border-slate-800 shadow-2xl p-5 space-y-4 animate-in fade-in zoom-in-95 duration-150"
                onClick={(e) => e.stopPropagation()}
            >
                <div className="flex items-start justify-between gap-3">
                    <div className="flex items-center gap-2.5">
                        <div
                            className="p-2 rounded-xl border shrink-0"
                            style={{
                                backgroundColor: 'var(--color-badge-bg)',
                                borderColor: 'var(--color-badge-border)',
                                color: 'var(--color-accent)',
                            }}
                        >
                            <KeyRound className="w-4 h-4" />
                        </div>
                        <div>
                            <h3 className="text-sm font-bold text-slate-900 dark:text-slate-100">
                                {t('accounts.reauth_required_title', 'Re-authentication Required')}
                            </h3>
                            <p className="text-xs text-slate-500 dark:text-slate-400">
                                {t('accounts.reauth_required_subtitle', 'OAuth token is missing required IDE permissions')}
                            </p>
                        </div>
                    </div>
                    <button
                        type="button"
                        onClick={handleClose}
                        disabled={status === 'loading'}
                        className="p-1 rounded-lg text-slate-400 hover:text-slate-600 dark:hover:text-slate-200 cursor-pointer disabled:opacity-40"
                    >
                        <X className="w-4 h-4" />
                    </button>
                </div>

                <div className="rounded-xl border border-slate-200/80 dark:border-slate-800 bg-slate-50/80 dark:bg-slate-900/50 p-3 space-y-1.5">
                    <div className="flex items-center justify-between gap-2">
                        <span className="text-[11px] font-medium text-slate-500 dark:text-slate-400">
                            {t('accounts.account', 'Account')}
                        </span>
                        <span
                            className="px-2 py-0.5 rounded-md text-xs font-semibold border truncate max-w-[260px]"
                            style={{
                                backgroundColor: 'var(--color-badge-bg)',
                                borderColor: 'var(--color-badge-border)',
                                color: 'var(--color-accent)',
                            }}
                        >
                            {reauthRequired.email}
                        </span>
                    </div>
                    <p className="text-[11px] text-slate-600 dark:text-slate-300 leading-relaxed">
                        {t(
                            'accounts.reauth_required_desc',
                            'Sign in again with Google so the IDE receives the updated aicode scope without signing you out.'
                        )}
                    </p>
                </div>

                {status === 'success' && (
                    <div className="flex items-center gap-2 px-3 py-2 rounded-xl bg-emerald-500/10 border border-emerald-500/30 text-emerald-600 dark:text-emerald-400 text-xs font-semibold">
                        <CheckCircle2 className="w-4 h-4 shrink-0" />
                        <span>{t('accounts.reauth_success', 'Account refreshed! Launching isolated IDE...')}</span>
                    </div>
                )}

                {status === 'error' && errorMessage && (
                    <div className="flex items-start gap-2 px-3 py-2 rounded-xl bg-rose-500/10 border border-rose-500/30 text-rose-600 dark:text-rose-400 text-xs">
                        <XCircle className="w-4 h-4 shrink-0 mt-0.5" />
                        <span className="break-words">{errorMessage}</span>
                    </div>
                )}

                <div className="flex items-center gap-2 pt-1">
                    <button
                        type="button"
                        onClick={handleStartSignIn}
                        disabled={status === 'loading' || status === 'success'}
                        className="flex-1 inline-flex items-center justify-center gap-2 px-3.5 py-2.5 rounded-xl text-xs font-bold text-white transition-opacity cursor-pointer disabled:opacity-60 hover:opacity-90"
                        style={{ backgroundColor: 'var(--color-primary-btn)' }}
                    >
                        {status === 'loading' ? (
                            <Loader2 className="w-4 h-4 animate-spin" />
                        ) : (
                            <Globe className="w-4 h-4" />
                        )}
                        <span>
                            {status === 'loading'
                                ? t('accounts.waiting_oauth', 'Waiting for Google Sign-In...')
                                : t('accounts.open_google_signin', 'Sign In with Google')}
                        </span>
                    </button>

                    <button
                        type="button"
                        onClick={handleCopyLink}
                        disabled={!oauthUrl || status === 'loading' || status === 'success'}
                        className="inline-flex items-center justify-center gap-1.5 px-3 py-2.5 rounded-xl text-xs font-semibold border border-slate-200 dark:border-slate-700 bg-white dark:bg-slate-900 text-slate-700 dark:text-slate-200 hover:bg-slate-50 dark:hover:bg-slate-800 transition-colors cursor-pointer disabled:opacity-40"
                        title={t('accounts.copy_login_link', 'Copy Login Link')}
                    >
                        {copied ? <Check className="w-3.5 h-3.5 text-emerald-500" /> : <Copy className="w-3.5 h-3.5" />}
                        <span>{copied ? t('common.copied', 'Copied') : t('accounts.copy_link', 'Copy Link')}</span>
                    </button>
                </div>
            </div>
        </div>,
        document.body
    );
}
