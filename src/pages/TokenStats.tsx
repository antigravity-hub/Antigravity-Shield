/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
import React, { useEffect, useState, useRef, useCallback } from 'react';
import { request as invoke } from '../utils/request';
import { useTranslation } from 'react-i18next';
import { AreaChart, Area, BarChart, Bar, XAxis, YAxis, CartesianGrid, Tooltip, ResponsiveContainer, PieChart, Pie, Cell, Legend } from 'recharts';
import { Clock, Calendar, CalendarDays, Users, Zap, TrendingUp, RefreshCw, Cpu, History, CheckCircle2, CalendarRange, Filter, Compass, ShieldCheck, Brain, DollarSign, Sparkles } from 'lucide-react';
import { TokenHeatmap, DailyTokenActivity } from '../components/stats/TokenHeatmap';
import { CONTAINER_MAX_WIDTH } from '../constants/layout';
import { useConfigStore } from '../stores/useConfigStore';
import { getAccentColor } from '../constants/accents';

interface TokenStatsAggregated {
    period: string;
    total_input_tokens: number;
    total_output_tokens: number;
    total_cached_tokens: number;
    total_thinking_tokens: number;
    total_tokens: number;
    request_count: number;
    estimated_cost_usd: number;
    cache_savings_usd: number;
    uncached_input_tokens?: number;
}

interface AccountTokenStats {
    account_email: string;
    total_input_tokens: number;
    total_output_tokens: number;
    total_cached_tokens: number;
    total_thinking_tokens: number;
    total_tokens: number;
    request_count: number;
    estimated_cost_usd: number;
    cache_savings_usd: number;
}

interface ModelTokenStats {
    model: string;
    total_input_tokens: number;
    total_output_tokens: number;
    total_cached_tokens: number;
    total_thinking_tokens: number;
    total_tokens: number;
    request_count: number;
    estimated_cost_usd: number;
    cache_savings_usd: number;
}

interface ModelTrendPoint {
    period: string;
    model_data: Record<string, number>;
}

interface AccountTrendPoint {
    period: string;
    account_data: Record<string, number>;
}

interface TokenStatsSummary {
    total_input_tokens: number;
    total_output_tokens: number;
    total_cached_tokens: number;
    total_thinking_tokens: number;
    total_tokens: number;
    total_requests: number;
    unique_accounts: number;
    estimated_cost_usd: number;
    cache_savings_usd: number;
}

export interface TokenHorizonMetrics {
    last_5h_tokens: number;
    last_5h_requests: number;
    avg_5h_tokens: number;
    last_24h_tokens: number;
    last_24h_requests: number;
    last_7d_tokens: number;
    last_7d_requests: number;
    daily_avg_tokens: number;
    hourly_burn_rate: number;
}

interface BrainScanResult {
    conversations_found: number;
    conversations_scanned: number;
    conversations_skipped: number;
    total_new_tokens: number;
    errors: string[];
}

type TimeRange = 'hourly' | 'daily' | 'weekly' | 'monthly' | 'yearly' | 'custom';
type ViewMode = 'model' | 'account';
type SourceFilter = 'all' | 'Antigravity IDE' | 'Antigravity Platform' | 'Antigravity CLI';


const formatNumber = (num: number | undefined | null): string => {
    const val = Number(num) || 0;
    if (val >= 1000000) return `${(val / 1000000).toFixed(1)}M`;
    if (val >= 1000) return `${(val / 1000).toFixed(1)}K`;
    return val.toString();
};

const formatUsd = (num: number | undefined | null): string => {
    const val = Number(num) || 0;
    if (val >= 1000) return `$${(val / 1000).toFixed(2)}K`;
    if (val >= 1) return `$${val.toFixed(2)}`;
    if (val >= 0.01) return `$${val.toFixed(3)}`;
    if (val > 0) return `$${val.toFixed(4)}`;
    return '$0.00';
};

const shortenModelName = (model: string): string => {
    // If it's already a canonical family name like "Gemini 3.8 Flash" or "OpenAI o3-mini", return it directly
    if (
        model.includes(' ') ||
        model.startsWith('Gemini') ||
        model.startsWith('Claude') ||
        model.startsWith('GPT') ||
        model.startsWith('OpenAI') ||
        model.startsWith('DeepSeek')
    ) {
        return model;
    }
    return model
        .replace(/^gemini-/i, 'g-')
        .replace(/^claude-/i, 'c-')
        .replace(/^deepseek-/i, 'ds-')
        .replace(/^gpt-/i, 'gpt-')
        .replace(/-preview[a-zA-Z0-9\-_]*/i, '')
        .replace(/-latest/i, '');
};

const TokenStats: React.FC = () => {
    const { t } = useTranslation();
    const [timeRange, setTimeRange] = useState<TimeRange>('daily');
    const [viewMode, setViewMode] = useState<ViewMode>('model');
    const [trendMetric, setTrendMetric] = useState<'tokens' | 'cost'>('tokens');
    const [sourceFilter, setSourceFilter] = useState<SourceFilter>('all');
    const [customStartDate, setCustomStartDate] = useState<string>('');
    const [customEndDate, setCustomEndDate] = useState<string>('');
    const [chartData, setChartData] = useState<TokenStatsAggregated[]>([]);
    const [accountData, setAccountData] = useState<AccountTokenStats[]>([]);
    const [modelData, setModelData] = useState<ModelTokenStats[]>([]);
    const [modelTrendData, setModelTrendData] = useState<any[]>([]);
    const [accountTrendData, setAccountTrendData] = useState<any[]>([]);
    const [allModels, setAllModels] = useState<string[]>([]);
    const [allAccounts, setAllAccounts] = useState<string[]>([]);
    const [summary, setSummary] = useState<TokenStatsSummary | null>(null);
    const [loading, setLoading] = useState(true);
    const [scanning, setScanning] = useState(false);
    const [scanResult, setScanResult] = useState<BrainScanResult | null>(null);
    const [heatmapData, setHeatmapData] = useState<DailyTokenActivity[]>([]);
    const [selectedHeatmapDate, setSelectedHeatmapDate] = useState<string | null>(null);
    const [horizonMetrics, setHorizonMetrics] = useState<TokenHorizonMetrics | null>(null);

    const { config } = useConfigStore();
    const currentAccent = React.useMemo(() => getAccentColor(config?.accent_color), [config?.accent_color]);

    const dynamicModelColors = React.useMemo(() => [
        currentAccent.secondaryHex,
        '#8b5cf6',
        currentAccent.hex,
        '#ec4899',
        '#f59e0b',
        '#6366f1',
        '#f43f5e',
        '#84cc16',
        '#a855f7',
        '#14b8a6',
        '#f97316',
        '#64748b',
        '#d946ef',
    ], [currentAccent]);

    const dynamicColors = React.useMemo(() => [
        currentAccent.secondaryHex,
        currentAccent.hex,
        '#8b5cf6',
        '#ec4899',
        '#f59e0b',
        '#6366f1',
        '#f43f5e',
    ], [currentAccent]);

    // Refs to avoid stale closures in event listeners
    const timeRangeRef = useRef<TimeRange>(timeRange);
    const sourceFilterRef = useRef<SourceFilter>(sourceFilter);
    const customStartDateRef = useRef<string>(customStartDate);
    const customEndDateRef = useRef<string>(customEndDate);

    useEffect(() => {
        timeRangeRef.current = timeRange;
    }, [timeRange]);

    useEffect(() => {
        sourceFilterRef.current = sourceFilter;
    }, [sourceFilter]);

    useEffect(() => {
        customStartDateRef.current = customStartDate;
    }, [customStartDate]);

    useEffect(() => {
        customEndDateRef.current = customEndDate;
    }, [customEndDate]);

    const handleScanBrain = async () => {
        setScanning(true);
        try {
            const res = await invoke<BrainScanResult>('scan_brain_conversations');
            setScanResult(res);
            await fetchData(false);
        } catch (error) {
            console.error('Brain scan failed:', error);
        } finally {
            setScanning(false);
        }
    };

    const fetchData = async (silent: boolean = false) => {
        if (!silent) {
            setLoading(true);
        }
        try {
            const currentRange = timeRangeRef.current;
            const currentSource = sourceFilterRef.current;
            const currentCustomStart = customStartDateRef.current;
            const currentCustomEnd = customEndDateRef.current;

            // Log active source filter when not all
            if (currentSource !== 'all') {
                console.debug(`Applying source filter: ${currentSource}`);
            }

            let hours = 24;
            let data: TokenStatsAggregated[] = [];
            let modelTrend: ModelTrendPoint[] = [];
            let accountTrend: AccountTrendPoint[] = [];

            switch (currentRange) {
                case 'hourly':
                    hours = 1;
                    data = await invoke<TokenStatsAggregated[]>('get_token_stats_hourly', { hours: 1 });
                    modelTrend = await invoke<ModelTrendPoint[]>('get_token_stats_model_trend_hourly', { hours: 1 });
                    accountTrend = await invoke<AccountTrendPoint[]>('get_token_stats_account_trend_hourly', { hours: 1 });
                    break;
                case 'daily':
                    hours = 24;
                    data = await invoke<TokenStatsAggregated[]>('get_token_stats_hourly', { hours: 24 });
                    modelTrend = await invoke<ModelTrendPoint[]>('get_token_stats_model_trend_hourly', { hours: 24 });
                    accountTrend = await invoke<AccountTrendPoint[]>('get_token_stats_account_trend_hourly', { hours: 24 });
                    break;
                case 'weekly':
                    hours = 168; // 7 days
                    data = await invoke<TokenStatsAggregated[]>('get_token_stats_daily', { days: 7 });
                    modelTrend = await invoke<ModelTrendPoint[]>('get_token_stats_model_trend_daily', { days: 7 });
                    accountTrend = await invoke<AccountTrendPoint[]>('get_token_stats_account_trend_daily', { days: 7 });
                    break;
                case 'monthly':
                    hours = 720; // 30 days
                    data = await invoke<TokenStatsAggregated[]>('get_token_stats_daily', { days: 30 });
                    modelTrend = await invoke<ModelTrendPoint[]>('get_token_stats_model_trend_daily', { days: 30 });
                    accountTrend = await invoke<AccountTrendPoint[]>('get_token_stats_account_trend_daily', { days: 30 });
                    break;
                case 'yearly':
                    hours = 8760; // 365 days
                    data = await invoke<TokenStatsAggregated[]>('get_token_stats_weekly', { weeks: 52 });
                    modelTrend = await invoke<ModelTrendPoint[]>('get_token_stats_model_trend_daily', { days: 365 });
                    accountTrend = await invoke<AccountTrendPoint[]>('get_token_stats_account_trend_daily', { days: 365 });
                    break;
                case 'custom':
                    hours = 8760;
                    data = await invoke<TokenStatsAggregated[]>('get_token_stats_daily', { days: 365 });
                    modelTrend = await invoke<ModelTrendPoint[]>('get_token_stats_model_trend_daily', { days: 365 });
                    accountTrend = await invoke<AccountTrendPoint[]>('get_token_stats_account_trend_daily', { days: 365 });

                    if (currentCustomStart || currentCustomEnd) {
                        data = data.filter((d) => {
                            const p = (d?.period || '').slice(0, 10);
                            if (currentCustomStart && p < currentCustomStart) return false;
                            if (currentCustomEnd && p > currentCustomEnd) return false;
                            return true;
                        });
                        modelTrend = modelTrend.filter((d) => {
                            const p = (d?.period || '').slice(0, 10);
                            if (currentCustomStart && p < currentCustomStart) return false;
                            if (currentCustomEnd && p > currentCustomEnd) return false;
                            return true;
                        });
                        accountTrend = accountTrend.filter((d) => {
                            const p = (d?.period || '').slice(0, 10);
                            if (currentCustomStart && p < currentCustomStart) return false;
                            if (currentCustomEnd && p > currentCustomEnd) return false;
                            return true;
                        });
                    }
                    break;
            }

            // Always fetch 365 days for annual heatmap
            try {
                const yearDaily = await invoke<TokenStatsAggregated[]>('get_token_stats_daily', { days: 365 });
                const heatActivities: DailyTokenActivity[] = yearDaily.map((d) => ({
                    date: d.period.slice(0, 10),
                    total_tokens: d.total_tokens || 0,
                    input_tokens: d.total_input_tokens || 0,
                    output_tokens: d.total_output_tokens || 0,
                    cached_tokens: d.total_cached_tokens || 0,
                    request_count: d.request_count || 0,
                }));
                setHeatmapData(heatActivities);
            } catch (err) {
                console.error('Failed to load heatmap data:', err);
            }

            setChartData(data.map(point => ({
                ...point,
                total_cached_tokens: point.total_cached_tokens || 0,
                uncached_input_tokens: Math.max((point.total_input_tokens || 0) - (point.total_cached_tokens || 0), 0)
            })));

            const models = new Set<string>();
            modelTrend.forEach(point => {
                Object.keys(point.model_data).forEach(m => models.add(m));
            });
            const modelList = Array.from(models);
            setAllModels(modelList);

            const transformedTrend = modelTrend.map(point => {
                const row: Record<string, any> = { period: point.period };
                modelList.forEach(model => {
                    row[model] = point.model_data[model] || 0;
                });
                return row;
            });
            setModelTrendData(transformedTrend);

            // Process Account Trend Data
            const accountsSet = new Set<string>();
            accountTrend.forEach(point => {
                Object.keys(point.account_data).forEach(acc => accountsSet.add(acc));
            });
            const accountList = Array.from(accountsSet);
            setAllAccounts(accountList);

            const transformedAccountTrend = accountTrend.map(point => {
                const row: Record<string, any> = { period: point.period };
                accountList.forEach(acc => {
                    row[acc] = point.account_data[acc] || 0;
                });
                return row;
            });
            setAccountTrendData(transformedAccountTrend);

            let [accounts, models_stats, summaryData, horizonData] = await Promise.all([
                invoke<AccountTokenStats[]>('get_token_stats_by_account', { hours }),
                invoke<ModelTokenStats[]>('get_token_stats_by_model', { hours }),
                invoke<TokenStatsSummary>('get_token_stats_summary', { hours }),
                invoke<TokenHorizonMetrics>('get_token_horizon_metrics').catch((err) => {
                    console.debug('Failed to get token horizon metrics:', err);
                    return null;
                })
            ]);

            if (horizonData) {
                setHorizonMetrics(horizonData);
            }

            if (currentRange === 'custom' && (currentCustomStart || currentCustomEnd)) {
                const totalInput = data.reduce((sum, d) => sum + (d.total_input_tokens || 0), 0);
                const totalOutput = data.reduce((sum, d) => sum + (d.total_output_tokens || 0), 0);
                const totalCached = data.reduce((sum, d) => sum + (d.total_cached_tokens || 0), 0);
                const totalThinking = data.reduce((sum, d) => sum + (d.total_thinking_tokens || 0), 0);
                const totalTok = data.reduce((sum, d) => sum + (d.total_tokens || 0), 0);
                const totalReq = data.reduce((sum, d) => sum + (d.request_count || 0), 0);
                const totalCost = data.reduce((sum, d) => sum + (d.estimated_cost_usd || 0), 0);
                const totalSavings = data.reduce((sum, d) => sum + (d.cache_savings_usd || 0), 0);

                summaryData = {
                    total_input_tokens: totalInput,
                    total_output_tokens: totalOutput,
                    total_cached_tokens: totalCached,
                    total_thinking_tokens: totalThinking,
                    total_tokens: totalTok,
                    total_requests: totalReq,
                    unique_accounts: summaryData.unique_accounts,
                    estimated_cost_usd: totalCost,
                    cache_savings_usd: totalSavings,
                };
            }

            setAccountData(accounts);
            setModelData(models_stats);
            setSummary(summaryData);
        } catch (error) {
            console.error('Failed to fetch token stats:', error);
        } finally {
            setLoading(false);
        }
    };

    useEffect(() => {
        fetchData(false);
    }, [timeRange, sourceFilter, customStartDate, customEndDate]);

    useEffect(() => {
        let unlistenFn: (() => void) | null = null;
        (async () => {
            try {
                const { listen } = await import('@tauri-apps/api/event');
                unlistenFn = await listen('live_token_stats_update', () => {
                    // Silent refresh so user selection is never interrupted or flickered
                    fetchData(true);
                });
            } catch (e) {
                // Ignore if not in Tauri window
            }
        })();

        return () => {
            if (unlistenFn) unlistenFn();
        };
    }, []);

    const pieData = accountData.slice(0, 8).map((account, index) => ({
        name: account.account_email.split('@')[0] + '...',
        value: account.total_tokens,
        fullEmail: account.account_email,
        color: dynamicColors[index % dynamicColors.length]
    }));

    const trendChartContainerRef = useRef<HTMLDivElement>(null);
    const [tooltipPosition, setTooltipPosition] = useState<{ x: number; y: number } | undefined>(undefined);

    // Ref and state for pie chart tooltip position
    const pieChartContainerRef = useRef<HTMLDivElement>(null);
    const [pieTooltipPosition, setPieTooltipPosition] = useState<{ x: number; y: number } | undefined>(undefined);

    // Handle mouse move to calculate tooltip position
    const handleTrendChartMouseMove = useCallback((e: any) => {
        if (!trendChartContainerRef.current || !e?.activeCoordinate) return;

        const containerRect = trendChartContainerRef.current.getBoundingClientRect();
        const tooltipWidth = 200; // Approximate tooltip width
        const rightEdgeThreshold = containerRect.width - tooltipWidth - 20; // 20px buffer

        const mouseXInContainer = e.activeCoordinate.x;

        if (mouseXInContainer > rightEdgeThreshold) {
            setTooltipPosition({
                x: e.activeCoordinate.x - tooltipWidth - 15,
                y: e.activeCoordinate.y
            });
        } else {
            setTooltipPosition(undefined); // Use default positioning
        }
    }, []);

    // Handle mouse move for pie chart to calculate tooltip position
    const handlePieChartMouseMove = useCallback((e: any) => {
        if (!pieChartContainerRef.current) return;

        const containerRect = pieChartContainerRef.current.getBoundingClientRect();
        const tooltipWidth = 180; // Approximate tooltip width for pie chart

        // Get mouse position relative to container
        if (e?.activeCoordinate) {
            const mouseXInContainer = e.activeCoordinate.x;
            const rightEdgeThreshold = containerRect.width - tooltipWidth - 20;

            if (mouseXInContainer > rightEdgeThreshold) {
                setPieTooltipPosition({
                    x: e.activeCoordinate.x - tooltipWidth - 15,
                    y: e.activeCoordinate.y
                });
            } else {
                setPieTooltipPosition(undefined);
            }
        }
    }, []);

    // Custom Tooltip for Trend Chart
    const CustomTrendTooltip = ({ active, payload, label }: any) => {
        if (!active || !payload || !payload.length) return null;

        // Sort payload by value descending
        const sortedPayload = [...payload].sort((a: any, b: any) => b.value - a.value);

        return (
            <div className="bg-white/95 dark:bg-gray-800/95 backdrop-blur-sm p-2.5 rounded-xl shadow-xl border border-gray-100 dark:border-gray-700 text-xs z-[100] min-w-[180px] pointer-events-none">
                <p className="font-semibold text-gray-700 dark:text-gray-200 mb-1.5 border-b border-gray-100 dark:border-gray-700 pb-1.5">
                    {label}
                </p>
                <div className="max-h-[180px] overflow-y-auto space-y-1 pr-1.5 scrollbar-thin scrollbar-thumb-gray-200 dark:scrollbar-thumb-gray-700">
                    {sortedPayload.map((entry: any, index: number) => {
                        const name = entry.name;
                        const displayName = viewMode === 'model' ? shortenModelName(name) : name.split('@')[0];
                        return (
                            <div key={index} className="flex items-center justify-between gap-4">
                                <div className="flex items-center gap-2 overflow-hidden">
                                    <div className="w-2 h-2 rounded-full flex-shrink-0" style={{ backgroundColor: entry.color }} />
                                    <span className="text-gray-500 dark:text-gray-400 truncate max-w-[120px]" title={name}>
                                        {displayName}
                                    </span>
                                </div>
                                <span className="font-mono font-medium text-gray-700 dark:text-gray-200">
                                    {formatNumber(entry.value)}
                                </span>
                            </div>
                        );
                    })}
                </div>
            </div>
        );
    };

    const UsageTrendTooltip = ({ active, payload, label }: any) => {
        if (!active || !payload || !payload.length) return null;
        const row = payload[0]?.payload || {};
        const items = [
            { label: t('token_stats.total', 'Total'), value: row.total_tokens || 0, color: '#111827' },
            { label: t('token_stats.input', 'Input'), value: row.total_input_tokens || 0, color: currentAccent.secondaryHex },
            { label: t('token_stats.cached_token', 'Cached Tokens'), value: row.total_cached_tokens || 0, color: currentAccent.hex },
            { label: t('token_stats.output', 'Output'), value: row.total_output_tokens || 0, color: '#8b5cf6' },
            { label: t('token_stats.thinking', 'Thinking'), value: row.total_thinking_tokens || 0, color: '#ec4899' },
        ];
        return (
            <div className="bg-white/95 dark:bg-gray-800/95 backdrop-blur-sm p-3 rounded-xl shadow-xl border border-gray-100 dark:border-gray-700 text-xs z-[100] pointer-events-none min-w-[195px]">
                {label && <p className="font-semibold text-gray-700 dark:text-gray-200 mb-2">{label}</p>}
                <div className="space-y-1">
                    {items.map((item) => (
                        <div key={item.label} className="flex items-center justify-between gap-4">
                            <div className="flex items-center gap-2">
                                <div className="w-2 h-2 rounded-full" style={{ backgroundColor: item.color }} />
                                <span className="text-gray-500 dark:text-gray-400">
                                    {item.label}:
                                </span>
                            </div>
                            <span className="font-mono font-medium text-gray-700 dark:text-gray-200 tabular-nums">
                                {formatNumber(item.value)}
                            </span>
                        </div>
                    ))}
                    <div className="flex items-center justify-between gap-4 pt-1.5 mt-1 border-t border-gray-100 dark:border-gray-700">
                        <span className="text-gray-500 dark:text-gray-400">
                            {t('token_stats.est_cost', 'Est. Cost')}:
                        </span>
                        <span className="font-mono font-semibold text-amber-600 dark:text-amber-400 tabular-nums">
                            {formatUsd(row.estimated_cost_usd)}
                        </span>
                    </div>
                    {(row.cache_savings_usd || 0) > 0 && (
                        <div className="flex items-center justify-between gap-4">
                            <span className="text-gray-500 dark:text-gray-400">
                                {t('token_stats.cache_saved', 'Cache Saved')}:
                            </span>
                            <span className="font-mono font-semibold text-emerald-600 dark:text-emerald-400 tabular-nums">
                                {formatUsd(row.cache_savings_usd)}
                            </span>
                        </div>
                    )}
                    <div className="flex items-center justify-between gap-4 pt-1 border-t border-gray-100 dark:border-gray-700">
                        <span className="text-gray-500 dark:text-gray-400">
                            {t('token_stats.requests', 'Requests')}:
                        </span>
                        <span className="font-mono font-medium text-gray-700 dark:text-gray-200 tabular-nums">
                            {(row.request_count || 0).toLocaleString()}
                        </span>
                    </div>
                </div>
            </div>
        );
    };

    // Custom Tooltip for Pie Chart
    const CustomPieTooltip = ({ active, payload }: any) => {
        if (!active || !payload || !payload.length) return null;
        const entry = payload[0];
        return (
            <div className="bg-white/95 dark:bg-gray-800/95 backdrop-blur-sm p-2.5 rounded-xl shadow-xl border border-gray-100 dark:border-gray-700 text-xs z-[100] pointer-events-none">
                <div className="flex items-center gap-2">
                    <div className="w-2 h-2 rounded-full" style={{ backgroundColor: entry.payload.color || entry.color }} />
                    <span className="text-gray-500 dark:text-gray-400">
                        {entry.payload.fullEmail || entry.name}:
                    </span>
                    <span className="font-mono font-medium text-gray-700 dark:text-gray-200">
                        {formatNumber(entry.value)}
                    </span>
                </div>
            </div>
        );
    };

    const getActivePeriodLabel = (): string => {
        if (selectedHeatmapDate) {
            return `${t('token_stats.period_selected_day', 'Filtered Day')}: ${selectedHeatmapDate}`;
        }
        if (timeRange === 'custom') {
            if (customStartDate && customEndDate) {
                return customStartDate === customEndDate 
                    ? `${t('token_stats.period_selected_day', 'Filtered Day')}: ${customStartDate}`
                    : `${customStartDate} → ${customEndDate}`;
            }
            if (customStartDate) return `≥ ${customStartDate}`;
            if (customEndDate) return `≤ ${customEndDate}`;
            return t('token_stats.custom_range', 'Custom Range');
        }
        switch (timeRange) {
            case 'hourly':
                return t('token_stats.period_hourly', 'Past 1 Hour');
            case 'daily':
                return t('token_stats.period_daily', 'Past 24 Hours');
            case 'weekly':
                return t('token_stats.period_weekly', 'Past 7 Days');
            case 'monthly':
                return t('token_stats.period_monthly', 'Past 30 Days');
            case 'yearly':
                return t('token_stats.period_yearly', 'Past 1 Year');
            default:
                return t('token_stats.period_daily', 'Past 24 Hours');
        }
    };

    return (
        <div className="h-full w-full overflow-y-auto">
            <div className={`p-5 space-y-4 ${CONTAINER_MAX_WIDTH}`}>
                <div className="flex flex-col md:flex-row items-start md:items-center justify-between gap-3">
                    <div className="flex items-center gap-3 flex-wrap">
                        <h1 className="text-2xl font-bold text-gray-800 dark:text-white flex items-center gap-2">
                            <Zap className="w-6 h-6 text-blue-500" />
                            {t('token_stats.title', 'Token Consumption Statistics')}
                        </h1>
                        <div 
                            className="hidden sm:flex items-center gap-1.5 px-2.5 py-1 rounded-full text-xs font-medium"
                            style={{
                                backgroundColor: 'var(--color-badge-bg)',
                                color: 'var(--color-badge-text)',
                                border: '1px solid var(--color-badge-border)',
                            }}
                        >
                            <span className="w-2 h-2 rounded-full animate-pulse" style={{ backgroundColor: 'var(--color-accent)' }}></span>
                            <span>{t('token_stats.live_sync', 'Live IDE / CLI Sync')}</span>
                        </div>
                    </div>

                    <div className="flex items-center gap-2 flex-wrap w-full md:w-auto justify-between md:justify-end">
                        {/* Time Range Pills */}
                        <div className="flex bg-gray-100 dark:bg-gray-800 rounded-lg p-1 flex-wrap gap-0.5">
                            <button
                                onClick={() => { setTimeRange('hourly'); setSelectedHeatmapDate(null); }}
                                className={`px-2.5 py-1 rounded-md text-xs font-medium transition-colors flex items-center gap-1 ${timeRange === 'hourly'
                                    ? 'bg-white dark:bg-gray-700 text-blue-600 shadow-sm'
                                    : 'text-gray-600 dark:text-gray-400 hover:text-gray-800 dark:hover:text-gray-200'
                                    }`}
                            >
                                <Clock className="w-3.5 h-3.5" />
                                {t('token_stats.hourly', 'Hour')}
                            </button>
                            <button
                                onClick={() => { setTimeRange('daily'); setSelectedHeatmapDate(null); }}
                                className={`px-2.5 py-1 rounded-md text-xs font-medium transition-colors flex items-center gap-1 ${timeRange === 'daily'
                                    ? 'bg-white dark:bg-gray-700 text-blue-600 shadow-sm'
                                    : 'text-gray-600 dark:text-gray-400 hover:text-gray-800 dark:hover:text-gray-200'
                                    }`}
                            >
                                <Calendar className="w-3.5 h-3.5" />
                                {t('token_stats.daily', 'Day')}
                            </button>
                            <button
                                onClick={() => { setTimeRange('weekly'); setSelectedHeatmapDate(null); }}
                                className={`px-2.5 py-1 rounded-md text-xs font-medium transition-colors flex items-center gap-1 ${timeRange === 'weekly'
                                    ? 'bg-white dark:bg-gray-700 text-blue-600 shadow-sm'
                                    : 'text-gray-600 dark:text-gray-400 hover:text-gray-800 dark:hover:text-gray-200'
                                    }`}
                            >
                                <CalendarDays className="w-3.5 h-3.5" />
                                {t('token_stats.weekly', 'Week')}
                            </button>
                            <button
                                onClick={() => { setTimeRange('monthly'); setSelectedHeatmapDate(null); }}
                                className={`px-2.5 py-1 rounded-md text-xs font-medium transition-colors flex items-center gap-1 ${timeRange === 'monthly'
                                    ? 'bg-white dark:bg-gray-700 text-blue-600 shadow-sm'
                                    : 'text-gray-600 dark:text-gray-400 hover:text-gray-800 dark:hover:text-gray-200'
                                    }`}
                            >
                                <CalendarRange className="w-3.5 h-3.5" />
                                {t('token_stats.monthly', 'Month')}
                            </button>
                            <button
                                onClick={() => { setTimeRange('yearly'); setSelectedHeatmapDate(null); }}
                                className={`px-2.5 py-1 rounded-md text-xs font-medium transition-colors flex items-center gap-1 ${timeRange === 'yearly'
                                    ? 'bg-white dark:bg-gray-700 text-blue-600 shadow-sm'
                                    : 'text-gray-600 dark:text-gray-400 hover:text-gray-800 dark:hover:text-gray-200'
                                    }`}
                            >
                                <CalendarRange className="w-3.5 h-3.5" />
                                {t('token_stats.yearly', 'Year')}
                            </button>
                            <button
                                onClick={() => { setTimeRange('custom'); setSelectedHeatmapDate(null); }}
                                className={`px-2.5 py-1 rounded-md text-xs font-medium transition-colors flex items-center gap-1 ${timeRange === 'custom'
                                    ? 'bg-white dark:bg-gray-700 text-blue-600 shadow-sm'
                                    : 'text-gray-600 dark:text-gray-400 hover:text-gray-800 dark:hover:text-gray-200'
                                    }`}
                            >
                                <Filter className="w-3.5 h-3.5" />
                                {t('token_stats.custom_range', 'Custom Range')}
                            </button>
                        </div>

                        <button
                            onClick={handleScanBrain}
                            disabled={scanning}
                            title={t('token_stats.scan_history', 'Scan History')}
                            className="px-3 py-1.5 rounded-lg bg-indigo-600 hover:bg-indigo-700 text-white text-xs font-medium transition-colors flex items-center gap-1.5 shadow-sm disabled:opacity-50"
                        >
                            <History className={`w-3.5 h-3.5 ${scanning ? 'animate-spin' : ''}`} />
                            <span>{scanning ? t('token_stats.scanning', 'Scanning...') : t('token_stats.scan_history', 'Scan History')}</span>
                        </button>
                        <button
                            onClick={() => fetchData(false)}
                            disabled={loading}
                            title={t('common.refresh', 'Refresh')}
                            className="p-1.5 rounded-lg bg-blue-500 text-white hover:bg-blue-600 transition-colors disabled:opacity-50"
                        >
                            <RefreshCw className={`w-4 h-4 ${loading ? 'animate-spin' : ''}`} />
                        </button>
                    </div>
                </div>

                {/* Source Filter Tabs & Custom Date Inputs */}
                <div className="flex flex-col sm:flex-row items-start sm:items-center justify-between gap-3 bg-white dark:bg-gray-800/60 p-2.5 rounded-xl border border-gray-200/80 dark:border-gray-700/80">
                    <div className="flex items-center gap-1.5 flex-wrap">
                        <span className="text-xs font-medium text-gray-500 dark:text-gray-400 mr-1 flex items-center gap-1">
                            <Filter className="w-3.5 h-3.5" />
                            {t('token_stats.filter_source', 'Source Filter')}:
                        </span>
                        <button
                            onClick={() => setSourceFilter('all')}
                            className={`px-2.5 py-1 rounded-lg text-xs font-medium transition-all ${
                                sourceFilter === 'all'
                                    ? 'bg-blue-600 text-white shadow-sm'
                                    : 'bg-gray-100 dark:bg-gray-700 text-gray-600 dark:text-gray-300 hover:bg-gray-200 dark:hover:bg-gray-600'
                            }`}
                        >
                            {t('token_stats.source_all', 'All Sources')}
                        </button>
                        <button
                            onClick={() => setSourceFilter('Antigravity IDE')}
                            className={`px-2.5 py-1 rounded-lg text-xs font-medium transition-all ${
                                sourceFilter === 'Antigravity IDE'
                                    ? 'bg-blue-600 text-white shadow-sm'
                                    : 'bg-gray-100 dark:bg-gray-700 text-gray-600 dark:text-gray-300 hover:bg-gray-200 dark:hover:bg-gray-600'
                            }`}
                        >
                            {t('token_stats.source_ide', 'Antigravity IDE')}
                        </button>
                        <button
                            onClick={() => setSourceFilter('Antigravity Platform')}
                            className={`px-2.5 py-1 rounded-lg text-xs font-medium transition-all ${
                                sourceFilter === 'Antigravity Platform'
                                    ? 'bg-blue-600 text-white shadow-sm'
                                    : 'bg-gray-100 dark:bg-gray-700 text-gray-600 dark:text-gray-300 hover:bg-gray-200 dark:hover:bg-gray-600'
                            }`}
                        >
                            {t('token_stats.source_platform', 'Antigravity Platform')}
                        </button>
                        <button
                            onClick={() => setSourceFilter('Antigravity CLI')}
                            className={`px-2.5 py-1 rounded-lg text-xs font-medium transition-all ${
                                sourceFilter === 'Antigravity CLI'
                                    ? 'bg-blue-600 text-white shadow-sm'
                                    : 'bg-gray-100 dark:bg-gray-700 text-gray-600 dark:text-gray-300 hover:bg-gray-200 dark:hover:bg-gray-600'
                            }`}
                        >
                            {t('token_stats.source_cli', 'Antigravity CLI (agy)')}
                        </button>
                    </div>

                    {timeRange === 'custom' && (
                        <div className="flex items-center gap-2 text-xs">
                            <input
                                type="date"
                                value={customStartDate}
                                onChange={(e) => setCustomStartDate(e.target.value)}
                                className="px-2.5 py-1 rounded-lg bg-gray-50 dark:bg-gray-700 border border-gray-200 dark:border-gray-600 text-gray-800 dark:text-gray-200 text-xs focus:ring-1 focus:ring-blue-500"
                            />
                            <span className="text-gray-400">→</span>
                            <input
                                type="date"
                                value={customEndDate}
                                onChange={(e) => setCustomEndDate(e.target.value)}
                                className="px-2.5 py-1 rounded-lg bg-gray-50 dark:bg-gray-700 border border-gray-200 dark:border-gray-600 text-gray-800 dark:text-gray-200 text-xs focus:ring-1 focus:ring-blue-500"
                            />
                        </div>
                    )}
                </div>

                {scanResult && (
                    <div className="p-3 bg-indigo-50 dark:bg-indigo-950/40 border border-indigo-200 dark:border-indigo-800/60 rounded-xl flex items-center justify-between text-xs text-indigo-800 dark:text-indigo-200">
                        <div className="flex items-center gap-2">
                            <CheckCircle2 className="w-4 h-4 text-indigo-600 dark:text-indigo-400 flex-shrink-0" />
                            <span>
                                {t('token_stats.scan_success', 'Transcript scan completed:')}{' '}
                                <strong>{scanResult.conversations_found}</strong> {t('token_stats.scan_summary_prefix', 'conversations checked')} ({scanResult.conversations_scanned} {t('token_stats.scan_new_scans', 'new')}, {scanResult.conversations_skipped} {t('token_stats.scan_already_up_to_date', 'up-to-date')}),{' '}
                                <strong>{formatNumber(scanResult.total_new_tokens)}</strong> {t('token_stats.scan_tokens_recovered', 'historical tokens recovered')}.
                            </span>
                        </div>
                        <button 
                            onClick={() => setScanResult(null)}
                            className="text-indigo-500 hover:text-indigo-700 dark:hover:text-indigo-300 font-medium px-2 py-0.5"
                        >
                            ✕
                        </button>
                    </div>
                )}

                {/* Annual GitHub-style Activity Heatmap */}
                <TokenHeatmap
                    dailyData={heatmapData}
                    selectedDate={selectedHeatmapDate}
                    onSelectDate={(dt) => {
                        setSelectedHeatmapDate(dt);
                        if (dt) {
                            setTimeRange('custom');
                            setCustomStartDate(dt);
                            setCustomEndDate(dt);
                        }
                    }}
                />

                {/* Token Horizon & Reality Benchmark Section */}
                {horizonMetrics && (
                    <div className="bg-gradient-to-br from-indigo-50/60 via-white to-purple-50/40 dark:from-indigo-950/20 dark:via-gray-800 dark:to-purple-950/20 rounded-2xl p-5 border border-indigo-100/80 dark:border-indigo-900/40 shadow-sm space-y-4">
                        <div className="flex flex-col sm:flex-row sm:items-center justify-between gap-2 border-b border-indigo-100/60 dark:border-indigo-900/30 pb-3">
                            <div className="flex items-center gap-2.5">
                                <div className="p-2 rounded-xl bg-indigo-500/10 dark:bg-indigo-500/20 text-indigo-600 dark:text-indigo-400">
                                    <Compass className="w-5 h-5" />
                                </div>
                                <div>
                                    <h2 className="text-base font-bold text-gray-900 dark:text-white flex items-center gap-2">
                                        {t('token_stats.horizon_title', 'Token Horizon')}
                                        <span className="text-[10px] font-semibold px-2 py-0.5 rounded-full bg-indigo-100 dark:bg-indigo-900/60 text-indigo-700 dark:text-indigo-300">
                                            {t('token_stats.reality_verified', 'Verified Real Data')}
                                        </span>
                                    </h2>
                                    <p className="text-xs text-gray-500 dark:text-gray-400 mt-0.5">
                                        {t('token_stats.horizon_desc', 'Real rolling 5-hour and 7-day usage metrics grounded in actual engineering limits')}
                                    </p>
                                </div>
                            </div>
                            <div className="flex items-center gap-2 self-start sm:self-auto">
                                <span className="inline-flex items-center gap-1.5 text-xs text-slate-500 dark:text-slate-400 bg-white/80 dark:bg-gray-800/80 px-2.5 py-1 rounded-lg border border-slate-200 dark:border-gray-700">
                                    <ShieldCheck className="w-3.5 h-3.5 text-emerald-500" />
                                    <span>{t('token_stats.db_grounded', 'SQLite Direct Data')}</span>
                                </span>
                            </div>
                        </div>

                        <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
                            {/* Card 1: 5-Hour Rolling Window */}
                            <div className="bg-white/90 dark:bg-gray-800/90 rounded-xl p-4 border border-blue-100 dark:border-blue-900/30 shadow-sm relative overflow-hidden group">
                                <div className="absolute top-0 right-0 w-24 h-24 bg-blue-500/5 rounded-bl-full pointer-events-none transition-transform group-hover:scale-110" />
                                <div className="flex items-center justify-between mb-2">
                                    <span className="text-xs font-semibold text-blue-600 dark:text-blue-400 flex items-center gap-1.5">
                                        <Clock className="w-3.5 h-3.5" />
                                        {t('token_stats.window_5h_title', 'Current 5h Rolling Window')}
                                    </span>
                                    <span className={`text-[10px] font-medium px-2 py-0.5 rounded-full ${
                                        horizonMetrics.last_5h_tokens > (horizonMetrics.avg_5h_tokens * 1.4)
                                            ? 'bg-amber-100 dark:bg-amber-950/60 text-amber-700 dark:text-amber-300'
                                            : 'bg-emerald-100 dark:bg-emerald-950/60 text-emerald-700 dark:text-emerald-300'
                                    }`}>
                                        {horizonMetrics.last_5h_tokens > (horizonMetrics.avg_5h_tokens * 1.4)
                                            ? t('token_stats.heavy_burst', '🔥 Heavy Agent Burst')
                                            : t('token_stats.steady_burn', '⚡ Steady Burn Rate')}
                                    </span>
                                </div>
                                <div className="text-2xl font-black text-gray-900 dark:text-white mb-1">
                                    {formatNumber(horizonMetrics.last_5h_tokens)}
                                    <span className="text-xs font-normal text-gray-500 dark:text-gray-400 ml-1">
                                        {t('token_stats.tokens', 'Tokens')}
                                    </span>
                                </div>
                                <div className="flex items-center justify-between text-xs text-gray-500 dark:text-gray-400 pt-2 border-t border-gray-100 dark:border-gray-700/60">
                                    <span>{horizonMetrics.last_5h_requests.toLocaleString()} {t('token_stats.requests', 'Requests')}</span>
                                    <span>{t('token_stats.avg_5h', '5h Avg:')} <strong>{formatNumber(horizonMetrics.avg_5h_tokens)}</strong></span>
                                </div>
                            </div>

                            {/* Card 2: 7-Day Weekly & Daily Pace */}
                            <div className="bg-white/90 dark:bg-gray-800/90 rounded-xl p-4 border border-purple-100 dark:border-purple-900/30 shadow-sm relative overflow-hidden group">
                                <div className="absolute top-0 right-0 w-24 h-24 bg-purple-500/5 rounded-bl-full pointer-events-none transition-transform group-hover:scale-110" />
                                <div className="flex items-center justify-between mb-2">
                                    <span className="text-xs font-semibold text-purple-600 dark:text-purple-400 flex items-center gap-1.5">
                                        <CalendarDays className="w-3.5 h-3.5" />
                                        {t('token_stats.window_7d_title', 'Weekly Total (Last 7 Days)')}
                                    </span>
                                    <span className="text-[10px] font-medium px-2 py-0.5 rounded-full bg-purple-100 dark:bg-purple-950/60 text-purple-700 dark:text-purple-300">
                                        {formatNumber(horizonMetrics.daily_avg_tokens)} / {t('token_stats.day', 'Day')}
                                    </span>
                                </div>
                                <div className="text-2xl font-black text-gray-900 dark:text-white mb-1">
                                    {formatNumber(horizonMetrics.last_7d_tokens)}
                                    <span className="text-xs font-normal text-gray-500 dark:text-gray-400 ml-1">
                                        {t('token_stats.tokens', 'Tokens')}
                                    </span>
                                </div>
                                <div className="flex items-center justify-between text-xs text-gray-500 dark:text-gray-400 pt-2 border-t border-gray-100 dark:border-gray-700/60">
                                    <span>{horizonMetrics.last_7d_requests.toLocaleString()} {t('token_stats.requests', 'Requests')}</span>
                                    <span>{t('token_stats.hourly_rate', 'Hourly Rate:')} <strong>{formatNumber(horizonMetrics.hourly_burn_rate)}</strong>/h</span>
                                </div>
                            </div>
                        </div>
                    </div>
                )}

                {summary && (
                    <div className="space-y-2.5">
                        <div className="flex items-center justify-between text-xs text-gray-500 dark:text-gray-400 px-1">
                            <span className="flex items-center gap-1.5 font-medium">
                                <CalendarDays className="w-3.5 h-3.5 text-blue-500" />
                                <span>{t('token_stats.active_range_summary', 'Aggregated Metrics For')}:</span>
                                <span
                                    className="font-semibold px-2.5 py-0.5 rounded-md border"
                                    style={{
                                        color: 'var(--color-accent)',
                                        backgroundColor: 'var(--color-badge-bg)',
                                        borderColor: 'var(--color-badge-border)',
                                    }}
                                >
                                    {getActivePeriodLabel()}
                                </span>
                            </span>
                        </div>
                        {/* Primary Hero KPIs: Volume, Cost, Cache Savings, Thinking */}
                        <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-4 mb-4">
                            <div className="bg-gradient-to-br from-white to-gray-50/90 dark:from-gray-800 dark:to-gray-800/60 rounded-xl p-4 shadow-sm border border-gray-200 dark:border-gray-700 hover:shadow-md transition-all">
                                <div className="flex items-center justify-between text-gray-500 dark:text-gray-400 text-xs font-medium mb-2">
                                    <span className="flex items-center gap-2">
                                        <span className="p-1.5 rounded-lg bg-gray-100 dark:bg-gray-700">
                                            <Zap className="w-4 h-4 text-gray-700 dark:text-gray-200" />
                                        </span>
                                        {t('token_stats.total_tokens', 'Total Tokens')}
                                    </span>
                                    <span className="text-[11px] font-mono tabular-nums text-gray-400">
                                        {summary.total_requests.toLocaleString()} {t('token_stats.req_short', 'req')}
                                    </span>
                                </div>
                                <div className="text-2xl font-bold text-gray-900 dark:text-white tabular-nums">
                                    {formatNumber(summary.total_tokens)}
                                </div>
                                <div className="mt-1.5 text-[11px] text-gray-500 dark:text-gray-400 truncate">
                                    {t('token_stats.active_period', 'Period')}:{' '}
                                    <span className="font-semibold" style={{ color: 'var(--color-accent)' }}>
                                        {getActivePeriodLabel()}
                                    </span>
                                </div>
                            </div>

                            <div className="bg-gradient-to-br from-amber-50/60 to-white dark:from-amber-900/15 dark:to-gray-800 rounded-xl p-4 shadow-sm border border-amber-200/70 dark:border-amber-800/40 hover:shadow-md transition-all">
                                <div className="flex items-center justify-between text-amber-700/90 dark:text-amber-400/90 text-xs font-medium mb-2">
                                    <span className="flex items-center gap-2">
                                        <span className="p-1.5 rounded-lg bg-amber-100/70 dark:bg-amber-900/40">
                                            <DollarSign className="w-4 h-4 text-amber-600 dark:text-amber-400" />
                                        </span>
                                        {t('token_stats.est_cost', 'Estimated Cost')}
                                    </span>
                                    <span className="text-[10px] px-1.5 py-0.5 rounded bg-amber-100/70 dark:bg-amber-900/40 text-amber-700 dark:text-amber-300 font-medium">
                                        AI Studio
                                    </span>
                                </div>
                                <div className="text-2xl font-bold text-amber-600 dark:text-amber-400 tabular-nums">
                                    {formatUsd(summary.estimated_cost_usd)}
                                </div>
                                <div className="mt-1.5 text-[11px] text-gray-500 dark:text-gray-400 tabular-nums truncate">
                                    {summary.total_requests > 0
                                        ? `${formatUsd((summary.estimated_cost_usd / summary.total_requests) * 1000)} / 1K req`
                                        : t('token_stats.no_requests', 'No requests')}
                                </div>
                            </div>

                            <div className="bg-gradient-to-br from-emerald-50/60 to-white dark:from-emerald-900/15 dark:to-gray-800 rounded-xl p-4 shadow-sm border border-emerald-200/70 dark:border-emerald-800/40 hover:shadow-md transition-all">
                                <div className="flex items-center justify-between text-emerald-700/90 dark:text-emerald-400/90 text-xs font-medium mb-2">
                                    <span className="flex items-center gap-2">
                                        <span className="p-1.5 rounded-lg bg-emerald-100/70 dark:bg-emerald-900/40">
                                            <Sparkles className="w-4 h-4 text-emerald-600 dark:text-emerald-400" />
                                        </span>
                                        {t('token_stats.cache_savings', 'Cache Savings')}
                                    </span>
                                    <span className="text-[11px] font-mono tabular-nums text-emerald-600 dark:text-emerald-400 font-semibold">
                                        {summary.total_input_tokens > 0
                                            ? `${((summary.total_cached_tokens / summary.total_input_tokens) * 100).toFixed(1)}% hit`
                                            : '0% hit'}
                                    </span>
                                </div>
                                <div className="text-2xl font-bold text-emerald-600 dark:text-emerald-400 tabular-nums">
                                    {formatUsd(summary.cache_savings_usd)}
                                </div>
                                <div className="mt-1.5 text-[11px] text-gray-500 dark:text-gray-400 tabular-nums truncate">
                                    {formatNumber(summary.total_cached_tokens)} {t('token_stats.cached_served', 'cached tokens')}
                                </div>
                            </div>

                            <div className="bg-gradient-to-br from-pink-50/60 to-white dark:from-pink-900/15 dark:to-gray-800 rounded-xl p-4 shadow-sm border border-pink-200/70 dark:border-pink-800/40 hover:shadow-md transition-all">
                                <div className="flex items-center justify-between text-pink-700/90 dark:text-pink-400/90 text-xs font-medium mb-2">
                                    <span className="flex items-center gap-2">
                                        <span className="p-1.5 rounded-lg bg-pink-100/70 dark:bg-pink-900/40">
                                            <Brain className="w-4 h-4 text-pink-600 dark:text-pink-400" />
                                        </span>
                                        {t('token_stats.thinking_tokens', 'Thinking Tokens')}
                                    </span>
                                    <span className="text-[11px] font-mono tabular-nums text-pink-600 dark:text-pink-400">
                                        {summary.total_output_tokens > 0
                                            ? `${((summary.total_thinking_tokens / summary.total_output_tokens) * 100).toFixed(0)}% out`
                                            : '0% out'}
                                    </span>
                                </div>
                                <div className="text-2xl font-bold text-pink-600 dark:text-pink-400 tabular-nums">
                                    {formatNumber(summary.total_thinking_tokens)}
                                </div>
                                <div className="mt-1.5 text-[11px] text-gray-500 dark:text-gray-400 truncate">
                                    {t('token_stats.reasoning_effort', 'Reasoning & CoT tokens')}
                                </div>
                            </div>
                        </div>

                        {/* Secondary Breakdown KPIs */}
                        <div className="grid grid-cols-2 lg:grid-cols-4 gap-4">
                            <div className="bg-white dark:bg-gray-800 rounded-xl p-3.5 shadow-sm border border-gray-200/80 dark:border-gray-700">
                                <div className="flex items-center gap-2 text-blue-600/80 dark:text-blue-400/80 text-xs font-medium mb-1">
                                    <TrendingUp className="w-3.5 h-3.5 text-blue-600 dark:text-blue-400" />
                                    {t('token_stats.input_tokens', 'Input Tokens')}
                                </div>
                                <div className="text-xl font-bold text-blue-600 dark:text-blue-400 tabular-nums">
                                    {formatNumber(summary.total_input_tokens)}
                                </div>
                                <div className="text-[11px] text-gray-400 tabular-nums">
                                    {formatNumber(Math.max(summary.total_input_tokens - summary.total_cached_tokens, 0))} {t('token_stats.uncached', 'uncached')}
                                </div>
                            </div>
                            <div className="bg-white dark:bg-gray-800 rounded-xl p-3.5 shadow-sm border border-gray-200/80 dark:border-gray-700">
                                <div className="flex items-center gap-2 text-purple-600/80 dark:text-purple-400/80 text-xs font-medium mb-1">
                                    <TrendingUp className="w-3.5 h-3.5 rotate-180 text-purple-600 dark:text-purple-400" />
                                    {t('token_stats.output_tokens', 'Output Tokens')}
                                </div>
                                <div className="text-xl font-bold text-purple-600 dark:text-purple-400 tabular-nums">
                                    {formatNumber(summary.total_output_tokens)}
                                </div>
                                <div className="text-[11px] text-gray-400 tabular-nums">
                                    {summary.total_tokens > 0
                                        ? `${((summary.total_output_tokens / summary.total_tokens) * 100).toFixed(1)}% ${t('token_stats.of_total', 'of total')}`
                                        : '0%'}
                                </div>
                            </div>
                            <div className="bg-white dark:bg-gray-800 rounded-xl p-3.5 shadow-sm border border-gray-200/80 dark:border-gray-700">
                                <div className="flex items-center gap-2 text-sky-600/80 dark:text-sky-400/80 text-xs font-medium mb-1">
                                    <Zap className="w-3.5 h-3.5 text-sky-600 dark:text-sky-400" />
                                    {t('token_stats.cached_token', 'Cached Tokens')}
                                </div>
                                <div className="text-xl font-bold text-sky-600 dark:text-sky-400 tabular-nums">
                                    {formatNumber(summary.total_cached_tokens)}
                                </div>
                                <div className="text-[11px] text-gray-400 tabular-nums">
                                    {summary.total_input_tokens > 0
                                        ? `${((summary.total_cached_tokens / summary.total_input_tokens) * 100).toFixed(1)}% ${t('token_stats.of_input', 'of input')}`
                                        : '0%'}
                                </div>
                            </div>
                            <div className="bg-white dark:bg-gray-800 rounded-xl p-3.5 shadow-sm border border-gray-200/80 dark:border-gray-700">
                                <div className="flex items-center gap-2 text-emerald-600/80 dark:text-emerald-400/80 text-xs font-medium mb-1">
                                    <Users className="w-3.5 h-3.5 text-emerald-600 dark:text-emerald-400" />
                                    {t('token_stats.fleet_activity', 'Accounts & Models')}
                                </div>
                                <div className="text-xl font-bold text-gray-800 dark:text-white tabular-nums">
                                    {summary.unique_accounts} <span className="text-sm font-normal text-gray-400">/ {modelData.length}</span>
                                </div>
                                <div className="text-[11px] text-gray-400">
                                    {t('token_stats.accounts_models_desc', 'active accounts / models')}
                                </div>
                            </div>
                        </div>
                    </div>
            )}

                <div className="bg-white dark:bg-gray-800 rounded-xl p-6 shadow-sm border border-gray-200 dark:border-gray-700">
                    <div className="flex items-center justify-between mb-4">
                        <h2 className="text-lg font-semibold text-gray-800 dark:text-white flex items-center gap-2">
                            {viewMode === 'model' ? (
                                <Cpu className="w-5 h-5 text-purple-500" />
                            ) : (
                                <Users className="w-5 h-5 text-green-500" />
                            )}
                            {viewMode === 'model'
                                ? t('token_stats.model_trend', 'Model Usage Trend')
                                : t('token_stats.account_trend', 'Account Usage Trend')
                            }
                        </h2>
                        <div className="flex bg-gray-100/80 dark:bg-gray-700/50 rounded-lg p-1">
                            <button
                                onClick={() => setViewMode('model')}
                                className={`px-3 py-1 text-xs font-medium rounded-md transition-all ${viewMode === 'model'
                                    ? 'bg-white dark:bg-gray-600 text-blue-600 dark:text-blue-400 shadow-sm'
                                    : 'text-gray-500 dark:text-gray-400 hover:text-gray-700 dark:hover:text-gray-200'
                                    }`}
                            >
                                {t('token_stats.by_model', 'By Model')}
                            </button>
                            <button
                                onClick={() => setViewMode('account')}
                                className={`px-3 py-1 text-xs font-medium rounded-md transition-all ${viewMode === 'account'
                                    ? 'bg-white dark:bg-gray-600 text-blue-600 dark:text-blue-400 shadow-sm'
                                    : 'text-gray-500 dark:text-gray-400 hover:text-gray-700 dark:hover:text-gray-200'
                                    }`}
                            >
                                {t('token_stats.by_account_view', 'By Account')}
                            </button>
                        </div>
                    </div>
                    <div className="h-72" ref={trendChartContainerRef}>
                        {modelTrendData.length > 0 && allModels.length > 0 ? (
                            <ResponsiveContainer width="100%" height="100%">
                                <AreaChart
                                    data={viewMode === 'model' ? modelTrendData : accountTrendData}
                                    onMouseMove={handleTrendChartMouseMove}
                                    onMouseLeave={() => setTooltipPosition(undefined)}
                                >
                                    <CartesianGrid strokeDasharray="3 3" vertical={false} stroke="#374151" strokeOpacity={0.15} />
                                    <XAxis
                                        dataKey="period"
                                        tick={{ fontSize: 11, fill: '#6b7280' }}
                                        minTickGap={20}
                                        tickFormatter={(val) => {
                                            if (!val) return '';
                                            if (val.includes(' ')) return val.split(' ')[1] || val;
                                            if (val.includes('-W')) return `W${val.split('-W')[1]}`;
                                            if (val.includes('-')) return val.split('-').slice(1).join('/');
                                            return val;
                                        }}
                                        axisLine={false}
                                        tickLine={false}
                                        dy={10}
                                    />
                                    <YAxis
                                        tick={{ fontSize: 11, fill: '#6b7280' }}
                                        tickFormatter={(val) => formatNumber(val)}
                                        axisLine={false}
                                        tickLine={false}
                                    />
                                    <Tooltip
                                        content={<CustomTrendTooltip />}
                                        cursor={{ stroke: '#6b7280', strokeWidth: 1, strokeDasharray: '4 4', fill: 'transparent' }}
                                        allowEscapeViewBox={{ x: true, y: true }}
                                        position={tooltipPosition}
                                        wrapperStyle={{ zIndex: 100 }}
                                    />
                                    <Legend
                                        formatter={(value) => viewMode === 'model' ? shortenModelName(value) : value.split('@')[0]}
                                        wrapperStyle={{
                                            fontSize: '11px',
                                            paddingTop: '10px',
                                            maxHeight: '60px',
                                            overflowY: 'auto',
                                            zIndex: 0
                                        }}
                                    />
                                    {(viewMode === 'model' ? allModels : allAccounts).map((item, index) => (
                                        <Area
                                            key={item}
                                            type="monotone"
                                            dataKey={item}
                                            stackId="1"
                                            stroke={viewMode === 'model' ? dynamicModelColors[index % dynamicModelColors.length] : dynamicColors[index % dynamicColors.length]}
                                            fill={viewMode === 'model' ? dynamicModelColors[index % dynamicModelColors.length] : dynamicColors[index % dynamicColors.length]}
                                            fillOpacity={0.6}
                                        />
                                    ))}
                                </AreaChart>
                            </ResponsiveContainer>
                        ) : (
                            <div className="h-full flex items-center justify-center text-gray-400">
                                {loading ? t('common.loading', 'Loading...') : t('token_stats.no_data', 'No data available')}
                            </div>
                        )}
                    </div>
                </div>

                <div className="grid grid-cols-1 lg:grid-cols-3 gap-6">
                    <div className="lg:col-span-2 bg-white dark:bg-gray-800 rounded-xl p-6 shadow-sm border border-gray-200 dark:border-gray-700 flex flex-col">
                        <div className="flex items-center justify-between mb-4">
                            <h2 className="text-lg font-semibold text-gray-800 dark:text-white">
                                {trendMetric === 'tokens'
                                    ? t('token_stats.usage_trend', 'Token Usage Trend')
                                    : t('token_stats.cost_trend', 'Estimated Cost & Savings Trend')}
                            </h2>
                            <div className="flex bg-gray-100/80 dark:bg-gray-700/50 rounded-lg p-1">
                                <button
                                    onClick={() => setTrendMetric('tokens')}
                                    className={`px-3 py-1 text-xs font-medium rounded-md transition-all ${trendMetric === 'tokens'
                                        ? 'bg-white dark:bg-gray-600 shadow-sm'
                                        : 'text-gray-500 dark:text-gray-400 hover:text-gray-700 dark:hover:text-gray-200'
                                        }`}
                                    style={trendMetric === 'tokens' ? { color: 'var(--color-accent)' } : undefined}
                                >
                                    {t('token_stats.tokens_tab', 'Tokens')}
                                </button>
                                <button
                                    onClick={() => setTrendMetric('cost')}
                                    className={`px-3 py-1 text-xs font-medium rounded-md transition-all ${trendMetric === 'cost'
                                        ? 'bg-white dark:bg-gray-600 shadow-sm'
                                        : 'text-gray-500 dark:text-gray-400 hover:text-gray-700 dark:hover:text-gray-200'
                                        }`}
                                    style={trendMetric === 'cost' ? { color: 'var(--color-accent)' } : undefined}
                                >
                                    {t('token_stats.cost_tab', 'Cost ($)')}
                                </button>
                            </div>
                        </div>
                        <div className="flex-1 min-h-[16rem]">
                            {chartData.length > 0 ? (
                                <ResponsiveContainer width="100%" height="100%">
                                    <BarChart data={chartData}>
                                        <CartesianGrid strokeDasharray="3 3" vertical={false} stroke="#374151" strokeOpacity={0.15} />
                                        <XAxis
                                            dataKey="period"
                                            tick={{ fontSize: 11, fill: '#6b7280' }}
                                            minTickGap={20}
                                            tickFormatter={(val) => {
                                                if (!val) return '';
                                                if (val.includes(' ')) return val.split(' ')[1] || val;
                                                if (val.includes('-W')) return `W${val.split('-W')[1]}`;
                                                if (val.includes('-')) return val.split('-').slice(1).join('/');
                                                return val;
                                            }}
                                            axisLine={false}
                                            tickLine={false}
                                            dy={10}
                                        />
                                        <YAxis
                                            tick={{ fontSize: 11, fill: '#6b7280' }}
                                            tickFormatter={(val) => trendMetric === 'cost' ? formatUsd(val) : formatNumber(val)}
                                            axisLine={false}
                                            tickLine={false}
                                        />
                                        <Tooltip
                                            content={<UsageTrendTooltip />}
                                            cursor={{ fill: 'transparent' }}
                                            allowEscapeViewBox={{ x: true, y: true }}
                                            wrapperStyle={{ zIndex: 100 }}
                                        />
                                        {trendMetric === 'tokens' ? (
                                            <>
                                                <Bar dataKey="total_cached_tokens" name={t('token_stats.cached_token', 'Cached Tokens')} stackId="input" fill={currentAccent.hex} radius={[0, 0, 4, 4]} maxBarSize={50} />
                                                <Bar dataKey="uncached_input_tokens" name={t('token_stats.input', 'Input')} stackId="input" fill={currentAccent.secondaryHex} radius={[4, 4, 0, 0]} maxBarSize={50} />
                                                <Bar dataKey="total_output_tokens" name={t('token_stats.output', 'Output')} fill="#8b5cf6" radius={[4, 4, 0, 0]} maxBarSize={50} />
                                            </>
                                        ) : (
                                            <>
                                                <Bar dataKey="estimated_cost_usd" name={t('token_stats.est_cost', 'Est. Cost ($)')} fill="#f59e0b" radius={[4, 4, 0, 0]} maxBarSize={50} />
                                                <Bar dataKey="cache_savings_usd" name={t('token_stats.cache_saved', 'Cache Saved ($)')} fill="#10b981" radius={[4, 4, 0, 0]} maxBarSize={50} />
                                            </>
                                        )}
                                    </BarChart>
                                </ResponsiveContainer>
                            ) : (
                                <div className="h-full flex items-center justify-center text-gray-400">
                                    {loading ? t('common.loading', 'Loading...') : t('token_stats.no_data', 'No data available')}
                                </div>
                            )}
                        </div>
                    </div>

                    <div className="bg-white dark:bg-gray-800 rounded-xl p-6 shadow-sm border border-gray-200 dark:border-gray-700">
                        <h2 className="text-lg font-semibold text-gray-800 dark:text-white mb-4">
                            {t('token_stats.by_account', 'Account Statistics')}
                        </h2>
                        <div className="h-48" ref={pieChartContainerRef}>
                            {pieData.length > 0 ? (
                                <ResponsiveContainer width="100%" height="100%">
                                    <PieChart
                                        onMouseMove={handlePieChartMouseMove}
                                        onMouseLeave={() => setPieTooltipPosition(undefined)}
                                    >
                                        <Pie
                                            data={pieData}
                                            cx="50%"
                                            cy="50%"
                                            innerRadius={40}
                                            outerRadius={70}
                                            paddingAngle={2}
                                            dataKey="value"
                                        >
                                            {pieData.map((entry, index) => (
                                                <Cell key={`cell-${index}`} fill={entry.color} />
                                            ))}
                                        </Pie>
                                        <Tooltip
                                            content={<CustomPieTooltip />}
                                            allowEscapeViewBox={{ x: true, y: true }}
                                            position={pieTooltipPosition}
                                            wrapperStyle={{ zIndex: 100 }}
                                        />
                                    </PieChart>
                                </ResponsiveContainer>
                            ) : (
                                <div className="h-full flex items-center justify-center text-gray-400">
                                    {loading ? t('common.loading', 'Loading...') : t('token_stats.no_data', 'No data available')}
                                </div>
                            )}
                        </div>
                        <div className="mt-4 space-y-2 max-h-32 overflow-y-auto">
                            {accountData.slice(0, 5).map((account, index) => (
                                <div key={account.account_email} className="flex items-center justify-between text-sm">
                                    <div className="flex items-center gap-2">
                                        <div
                                            className="w-3 h-3 rounded-full"
                                            style={{ backgroundColor: dynamicColors[index % dynamicColors.length] }}
                                        />
                                        <span className="text-gray-600 dark:text-gray-300 truncate max-w-[120px]">
                                            {account.account_email.split('@')[0]}
                                        </span>
                                    </div>
                                    <span className="font-medium text-gray-800 dark:text-white">
                                        {formatNumber(account.total_tokens)}
                                    </span>
                                </div>
                            ))}
                        </div>
                    </div>
                </div>


                {
                    modelData.length > 0 && viewMode === 'model' && (
                        <div className="bg-white dark:bg-gray-800 rounded-xl p-6 shadow-sm border border-gray-200 dark:border-gray-700">
                            <h2 className="text-lg font-semibold text-gray-800 dark:text-white mb-4 flex items-center gap-2">
                                <Cpu className="w-5 h-5 text-blue-500" />
                                {t('token_stats.model_details', 'Model Detailed Statistics')}
                            </h2>
                            <div className="overflow-x-auto">
                                <table className="w-full text-sm">
                                    <thead>
                                        <tr className="border-b border-gray-200 dark:border-gray-700">
                                            <th className="text-left py-3 px-4 font-medium text-gray-500 dark:text-gray-400">
                                                {t('token_stats.model', 'Model')}
                                            </th>
                                            <th className="text-right py-3 px-4 font-medium text-gray-500 dark:text-gray-400">
                                                {t('token_stats.requests', 'Requests')}
                                            </th>
                                            <th className="text-right py-3 px-4 font-medium text-gray-500 dark:text-gray-400">
                                                {t('token_stats.input', 'Input')}
                                            </th>
                                            <th className="text-right py-3 px-4 font-medium text-gray-500 dark:text-gray-400">
                                                {t('token_stats.output', 'Output')}
                                            </th>
                                            <th className="text-right py-3 px-4 font-medium text-gray-500 dark:text-gray-400">
                                                {t('token_stats.cached_token', 'Cached Tokens')}
                                            </th>
                                            <th className="text-right py-3 px-4 font-medium text-gray-500 dark:text-gray-400">
                                                {t('token_stats.thinking', 'Thinking')}
                                            </th>
                                            <th className="text-right py-3 px-4 font-medium text-gray-500 dark:text-gray-400">
                                                {t('token_stats.total', 'Total')}
                                            </th>
                                            <th className="text-right py-3 px-4 font-medium text-gray-500 dark:text-gray-400">
                                                {t('token_stats.est_cost', 'Est. Cost')}
                                            </th>
                                            <th className="text-right py-3 px-4 font-medium text-gray-500 dark:text-gray-400">
                                                {t('token_stats.percentage', 'Percentage')}
                                            </th>
                                        </tr>
                                    </thead>
                                    <tbody>
                                        {modelData.map((model, index) => {
                                            const percentage = summary && summary.total_tokens > 0 ? ((model.total_tokens / summary.total_tokens) * 100).toFixed(1) : '0';
                                            return (
                                                <tr
                                                    key={model.model}
                                                    className="border-b border-gray-100 dark:border-gray-700/50 hover:bg-gray-50 dark:hover:bg-gray-700/30"
                                                >
                                                    <td className="py-3 px-4">
                                                        <div className="flex items-center gap-2">
                                                            <div
                                                                className="w-3 h-3 rounded-full"
                                                                style={{ backgroundColor: dynamicModelColors[index % dynamicModelColors.length] }}
                                                            />
                                                            <span className="text-gray-800 dark:text-white font-medium">
                                                                {model.model}
                                                            </span>
                                                        </div>
                                                    </td>
                                                    <td className="py-3 px-4 text-right text-gray-600 dark:text-gray-300 tabular-nums">
                                                        {model.request_count.toLocaleString()}
                                                    </td>
                                                    <td className="py-3 px-4 text-right text-blue-600 tabular-nums">
                                                        {formatNumber(model.total_input_tokens)}
                                                    </td>
                                                    <td className="py-3 px-4 text-right text-purple-600 tabular-nums">
                                                        {formatNumber(model.total_output_tokens)}
                                                    </td>
                                                    <td className="py-3 px-4 text-right text-sky-600 tabular-nums">
                                                        {formatNumber(model.total_cached_tokens)}
                                                    </td>
                                                    <td className="py-3 px-4 text-right text-pink-600 dark:text-pink-400 tabular-nums">
                                                        {formatNumber(model.total_thinking_tokens)}
                                                    </td>
                                                    <td className="py-3 px-4 text-right font-semibold text-gray-800 dark:text-white tabular-nums">
                                                        {formatNumber(model.total_tokens)}
                                                    </td>
                                                    <td className="py-3 px-4 text-right font-semibold text-amber-600 dark:text-amber-400 tabular-nums">
                                                        {formatUsd(model.estimated_cost_usd)}
                                                    </td>
                                                    <td className="py-3 px-4 text-right">
                                                        <div className="flex items-center justify-end gap-2">
                                                            <div className="w-16 bg-gray-200 dark:bg-gray-700 rounded-full h-2">
                                                                <div
                                                                    className="h-2 rounded-full"
                                                                    style={{
                                                                        width: `${percentage}%`,
                                                                        backgroundColor: dynamicModelColors[index % dynamicModelColors.length]
                                                                    }}
                                                                />
                                                            </div>
                                                            <span className="text-gray-600 dark:text-gray-300 w-12 text-right">
                                                                {percentage}%
                                                            </span>
                                                        </div>
                                                    </td>
                                                </tr>
                                            );
                                        })}
                                    </tbody>
                                </table>
                            </div>
                        </div>
                    )
                }



                {
                    accountData.length > 0 && viewMode === 'account' && (
                        <div className="bg-white dark:bg-gray-800 rounded-xl p-6 shadow-sm border border-gray-200 dark:border-gray-700">
                            <h2 className="text-lg font-semibold text-gray-800 dark:text-white mb-4">
                                {t('token_stats.account_details', 'Account Detailed Statistics')}
                            </h2>
                            <div className="overflow-x-auto">
                                <table className="w-full text-sm">
                                    <thead>
                                        <tr className="border-b border-gray-200 dark:border-gray-700">
                                            <th className="text-left py-3 px-4 font-medium text-gray-500 dark:text-gray-400">
                                                {t('token_stats.account', 'Account')}
                                            </th>
                                            <th className="text-right py-3 px-4 font-medium text-gray-500 dark:text-gray-400">
                                                {t('token_stats.requests', 'Requests')}
                                            </th>
                                            <th className="text-right py-3 px-4 font-medium text-gray-500 dark:text-gray-400">
                                                {t('token_stats.input', 'Input')}
                                            </th>
                                            <th className="text-right py-3 px-4 font-medium text-gray-500 dark:text-gray-400">
                                                {t('token_stats.output', 'Output')}
                                            </th>
                                            <th className="text-right py-3 px-4 font-medium text-gray-500 dark:text-gray-400">
                                                {t('token_stats.cached_token', 'Cached Tokens')}
                                            </th>
                                            <th className="text-right py-3 px-4 font-medium text-gray-500 dark:text-gray-400">
                                                {t('token_stats.thinking', 'Thinking')}
                                            </th>
                                            <th className="text-right py-3 px-4 font-medium text-gray-500 dark:text-gray-400">
                                                {t('token_stats.total', 'Total')}
                                            </th>
                                            <th className="text-right py-3 px-4 font-medium text-gray-500 dark:text-gray-400">
                                                {t('token_stats.est_cost', 'Est. Cost')}
                                            </th>
                                        </tr>
                                    </thead>
                                    <tbody>
                                        {accountData.map((account) => (
                                            <tr
                                                key={account.account_email}
                                                className="border-b border-gray-100 dark:border-gray-700/50 hover:bg-gray-50 dark:hover:bg-gray-700/30"
                                            >
                                                <td className="py-3 px-4 text-gray-800 dark:text-white">
                                                    {account.account_email}
                                                </td>
                                                <td className="py-3 px-4 text-right text-gray-600 dark:text-gray-300 tabular-nums">
                                                    {account.request_count.toLocaleString()}
                                                </td>
                                                <td className="py-3 px-4 text-right text-blue-600 tabular-nums">
                                                    {formatNumber(account.total_input_tokens)}
                                                </td>
                                                <td className="py-3 px-4 text-right text-purple-600 tabular-nums">
                                                    {formatNumber(account.total_output_tokens)}
                                                </td>
                                                <td className="py-3 px-4 text-right text-sky-600 tabular-nums">
                                                    {formatNumber(account.total_cached_tokens)}
                                                </td>
                                                <td className="py-3 px-4 text-right text-pink-600 dark:text-pink-400 tabular-nums">
                                                    {formatNumber(account.total_thinking_tokens)}
                                                </td>
                                                <td className="py-3 px-4 text-right font-semibold text-gray-800 dark:text-white tabular-nums">
                                                    {formatNumber(account.total_tokens)}
                                                </td>
                                                <td className="py-3 px-4 text-right font-semibold text-amber-600 dark:text-amber-400 tabular-nums">
                                                    {formatUsd(account.estimated_cost_usd)}
                                                </td>
                                            </tr>
                                        ))}
                                    </tbody>
                                </table>
                            </div>
                        </div>
                    )
                }
            </div>
        </div>
    );
};

export default TokenStats;
