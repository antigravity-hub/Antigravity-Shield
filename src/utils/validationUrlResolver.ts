/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
import { recheckAccount } from '../services/accountService';
import { useAccountStore } from '../stores/useAccountStore';
import { cleanValidationUrl } from './guideOpener';

export const VALIDATION_URL_TTL_MS = 5 * 60 * 1000;
const SEVEN_DAYS_SEC = 7 * 86400;

export interface FreshValidationUrlResult {
    status: 'ready' | 'healthy' | 'fallback';
    url: string | null;
    refreshed: boolean;
    error?: string;
}

interface CacheEntry {
    url: string;
    fetchedAt: number;
}

const freshUrlCache = new Map<string, CacheEntry>();
const inFlightRequests = new Map<string, Promise<FreshValidationUrlResult>>();

/**
 * Static Google Terms of Service appeal URLs never expire and must not trigger a recheck probe.
 */
export function isStaticAppealUrl(url: string): boolean {
    const lower = url.toLowerCase();
    return lower.includes('forms.gle') || lower.includes('antigravity.google.com/appeal');
}

export function recordFreshValidationUrl(accountId: string, url: string): void {
    freshUrlCache.set(accountId, { url, fetchedAt: Date.now() });
}

export function invalidateValidationUrlCache(accountId: string): void {
    freshUrlCache.delete(accountId);
}

/**
 * Resolve a fresh Google verification URL on demand using a 5-minute TTL cache.
 * Concurrent callers for the same account share a single in-flight probe request.
 */
export async function resolveFreshValidationUrl(
    account: { id: string; validation_blocked_until?: number },
    fallbackUrl: string | null,
    options?: { force?: boolean }
): Promise<FreshValidationUrlResult> {
    const cleanedFallback = fallbackUrl ? cleanValidationUrl(fallbackUrl) : null;

    if (cleanedFallback && isStaticAppealUrl(cleanedFallback)) {
        return { status: 'ready', url: cleanedFallback, refreshed: false };
    }

    const now = Date.now();
    if (!options?.force) {
        const cached = freshUrlCache.get(account.id);
        if (cached && now - cached.fetchedAt < VALIDATION_URL_TTL_MS) {
            return { status: 'ready', url: cached.url, refreshed: false };
        }

        if (cleanedFallback && typeof account.validation_blocked_until === 'number') {
            const estimatedFetchedAtMs = (account.validation_blocked_until - SEVEN_DAYS_SEC) * 1000;
            const ageMs = now - estimatedFetchedAtMs;
            if (ageMs >= 0 && ageMs < VALIDATION_URL_TTL_MS) {
                freshUrlCache.set(account.id, { url: cleanedFallback, fetchedAt: estimatedFetchedAtMs });
                return { status: 'ready', url: cleanedFallback, refreshed: false };
            }
        }
    }

    const existing = inFlightRequests.get(account.id);
    if (existing) {
        return existing;
    }

    const request = (async (): Promise<FreshValidationUrlResult> => {
        try {
            const res = await recheckAccount(account.id);
            if (res.verdict === 'healthy' || res.probe?.healthy) {
                invalidateValidationUrlCache(account.id);
                await useAccountStore.getState().fetchAccounts();
                return { status: 'healthy', url: null, refreshed: true };
            }
            if (res.probe?.url) {
                const freshUrl = cleanValidationUrl(res.probe.url);
                recordFreshValidationUrl(account.id, freshUrl);
                void useAccountStore.getState().fetchAccounts();
                return { status: 'ready', url: freshUrl, refreshed: true };
            }
            return { status: 'fallback', url: cleanedFallback, refreshed: false };
        } catch (err: unknown) {
            const message = err instanceof Error ? err.message : String(err);
            return { status: 'fallback', url: cleanedFallback, refreshed: false, error: message };
        } finally {
            inFlightRequests.delete(account.id);
        }
    })();

    inFlightRequests.set(account.id, request);
    return request;
}
