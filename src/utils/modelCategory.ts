/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
/**
 * model分类Utility functions（none React / icons 依赖，可在 Node 环境直接导入）
 */

export type ModelCategory = 'gemini-pro' | 'gemini-flash' | 'gemini-pro-image' | 'gemini-flash-image' | 'claude' | 'other';

export function categorizeModel(name: string): ModelCategory {
    const n = name.trim().toLowerCase();
    const isGemini = n.startsWith('gemini-');
    const isImage = (isGemini && n.includes('image')) || n.startsWith('image') || n.startsWith('imagen');
    if (isImage) return n.includes('flash') ? 'gemini-flash-image' : 'gemini-pro-image';
    if (isGemini && (n.includes('argon') || n.includes('carbon') || n.includes('neon') || n.includes('pro'))) return 'gemini-pro';
    if (isGemini && (n.includes('flash') || n.includes('hydrogen'))) return 'gemini-flash';
    if (n.includes('claude') || n.includes('opus') || n.includes('sonnet') || n.includes('haiku')) return 'claude';
    return 'other';
}

export interface ModelDisplayNameInput {
    name: string;
    display_name?: string;
}

const DEFAULT_MODEL_LABELS: Record<string, string> = {
    'gemini-4-argon': 'Gemini 4 Argon',
    'gemini-4-argon-high': 'Gemini 4 Argon High',
    'gemini-4-argon-medium': 'Gemini 4 Argon Medium',
    'gemini-4-argon-low': 'Gemini 4 Argon Low',
    'gemini-4-carbon': 'Gemini 4 Carbon',
    'gemini-4-carbon-high': 'Gemini 4 Carbon High',
    'gemini-4-carbon-medium': 'Gemini 4 Carbon Medium',
    'gemini-4-carbon-low': 'Gemini 4 Carbon Low',
    'gemini-4-neon': 'Gemini 4 Neon',
    'gemini-4-neon-high': 'Gemini 4 Neon High',
    'gemini-4-neon-medium': 'Gemini 4 Neon Medium',
    'gemini-4-neon-low': 'Gemini 4 Neon Low',
    'gemini-4-neon-xhigh': 'Gemini 4 Neon XHigh',
    'gemini-4-hydrogen': 'Gemini 4 Hydrogen',
    'gemini-4-hydrogen-high': 'Gemini 4 Hydrogen High',
    'gemini-4-hydrogen-medium': 'Gemini 4 Hydrogen Medium',
    'gemini-4-hydrogen-low': 'Gemini 4 Hydrogen Low',
    'gemini-4-hydrogen-xhigh': 'Gemini 4 Hydrogen XHigh',
    'gemini-4-flash': 'Gemini 4 Flash',
    'gemini-4-flash-thinking': 'Gemini 4 Flash (Thinking)',
    'gemini-4.0-flash': 'Gemini 4 Flash',
    'gemini-pro-agent': 'Gemini 3.1 Pro (High)',
    'gemini-3.1-pro-high': 'Gemini 3.1 Pro High',
    'gemini-3-pro-high': 'Gemini 3.1 Pro High',
    'gemini-3.1-pro': 'Gemini 3.1 Pro',
    'gemini-3.1-pro-low': 'Gemini 3.1 Pro Low',
    'gemini-3-pro-low': 'Gemini 3.1 Pro Low',
    'gemini-2.5-pro': 'Gemini 2.5 Pro',
    'gemini-3-flash-agent': 'Gemini 3 Flash (High)',
    'gemini-3.1-flash': 'Gemini 3.1 Flash',
    'gemini-3-flash': 'Gemini 3 Flash',
    'gemini-2.5-flash': 'Gemini 2.5 Flash',
    'gemini-3.1-flash-image': 'Gemini 3.1 Flash Image',
    'gemini-3-pro-image': 'Gemini 3 Image',
    'claude-sonnet-5-5-high': 'Claude Sonnet 5.5 High',
    'claude-sonnet-5-5-medium': 'Claude Sonnet 5.5 Medium',
    'claude-sonnet-5-5-low': 'Claude Sonnet 5.5 Low',
    'claude-opus-5-5-high': 'Claude Opus 5.5 High',
    'claude-opus-5-5-medium': 'Claude Opus 5.5 Medium',
    'claude-opus-5-5-low': 'Claude Opus 5.5 Low',
    'claude-sonnet-4-6': 'Claude Sonnet 4.6 (Thinking)',
    'claude-opus-4-6-thinking': 'Claude Opus 4.6 (Thinking)',
    'claude-sonnet-4-5': 'Claude Sonnet 4.5 (Thinking)',
    'claude-haiku-4-5': 'Claude Haiku 4.5',
};

const dynamicKnownModels = new Set<string>();

// default填入预设model列表中的所有model键
for (const key of Object.keys(DEFAULT_MODEL_LABELS)) {
    dynamicKnownModels.add(key.trim().toLowerCase());
}

/**
 * 动态注册已知model（来自config、API response或accountquota）
 * 保证系统永远能感知到最新发布的model，none需代码硬编码发版。
 */
export function registerKnownModels(modelNames: (string | undefined | null)[] | string): void {
    const names = Array.isArray(modelNames) ? modelNames : [modelNames];
    for (const name of names) {
        if (name && typeof name === 'string') {
            const clean = name.trim().toLowerCase();
            if (clean) {
                dynamicKnownModels.add(clean);
            }
        }
    }
}

/**
 * 判断是否为基础通用代际quota桶（如 gemini-3-flash, gemini-3-pro-high, gemini-pro-agent 等）
 * 这些名称代表整个代际家族的通用quota槽位，而非特定locked的微版本。
 */
export function isBaseQuotaBucket(name: string): boolean {
    const n = name.trim().toLowerCase();
    if (n === 'gemini-pro-agent' || n === 'gemini-flash-agent') return true;

    // 匹配如 gemini-3-flash, gemini-3-pro, gemini-3-flash-agent, gemini-3-pro-high, gemini-4-flash 等基础代际名称
    // 不匹配带有具体小数微版本的model（如 gemini-3.8-flash, gemini-3.5-flash, gemini-2.5-flash, gemini-3.1-flash-image）
    const match = n.match(/^gemini-(\d+)-(flash|pro)(?:-(high|low|agent))?$/);
    return Boolean(match);
}

/**
 * 动态get指定类别中版本最高、性能最强的旗舰代表model标识
 * 支持 majorVersion 参数限制在相同代际（如 Gemini 3 桶提升到 3.8，Gemini 4 桶提升到 4.x）
 */
export function getLatestModelForCategory(category: ModelCategory, majorVersion?: number): string | undefined {
    const candidates: string[] = [];
    for (const name of dynamicKnownModels) {
        if (categorizeModel(name) === category) {
            if (majorVersion !== undefined) {
                const match = name.match(/gemini-(\d+)/);
                if (match && parseInt(match[1], 10) !== majorVersion) {
                    continue;
                }
            }
            candidates.push(name);
        }
    }
    if (candidates.length === 0) return undefined;
    return candidates.sort((a, b) => extractModelScore(b) - extractModelScore(a))[0];
}

/**
 * 智能自动格式化model显示名称：
 * 将未知或新发布的 Gemini/Claude model名称（如 gemini-3.8-flash, gemini-4-flash）自动格式化为美观的标签（Gemini 4 Flash），none需手动录入。
 */
export function autoFormatModelName(name: string): string {
    return name
        .split('-')
        .filter(word => word.toLowerCase() !== 'tiered')
        .map(word => {
            if (word.toLowerCase() === 'gemini') return 'Gemini';
            if (word.toLowerCase() === 'claude') return 'Claude';
            if (word.toLowerCase() === 'pro') return 'Pro';
            if (word.toLowerCase() === 'flash') return 'Flash';
            if (word.toLowerCase() === 'thinking') return '(Thinking)';
            if (word.toLowerCase() === 'high') return 'High';
            if (word.toLowerCase() === 'low') return 'Low';
            if (word.toLowerCase() === 'image') return 'Image';
            return word.charAt(0).toUpperCase() + word.slice(1);
        })
        .join(' ');
}

export function getModelDisplayName(
    model: ModelDisplayNameInput | null | undefined,
    fallback?: string,
): string {
    if (model) {
        const rawName = model.name ? model.name.trim().toLowerCase() : '';
        const explicitDisplayName = model.display_name?.trim();

        // If 显式传入了 display_name，并且不是陈旧的通用基础桶名称或 Google API 的exception旧别名
        if (explicitDisplayName) {
            const isStaleBaseDisplayName =
                rawName === 'gemini-3-flash' && explicitDisplayName.toLowerCase() === 'gemini 3 flash';
            const isGoogleLegacyAnomaly =
                rawName.startsWith('gemini-2') && explicitDisplayName.toLowerCase().includes('3.5');
            if (!isStaleBaseDisplayName && !isGoogleLegacyAnomaly) {
                return explicitDisplayName;
            }
        }

        if (rawName) {
            // If 是通用代际quota桶，动态探测并提升为同代际下已知最高版本的旗舰model标签
            if (isBaseQuotaBucket(rawName)) {
                const category = categorizeModel(rawName);
                const genMatch = rawName.match(/gemini-(\d+)/);
                const majorVersion = genMatch ? parseInt(genMatch[1], 10) : (rawName.includes('gemini') ? 3 : undefined);
                const latest = getLatestModelForCategory(category, majorVersion);
                if (latest && latest !== rawName) {
                    const latestScore = extractModelScore(latest);
                    const currentScore = extractModelScore(rawName);
                    if (latestScore > currentScore) {
                        return DEFAULT_MODEL_LABELS[latest] || autoFormatModelName(latest);
                    }
                }
            }

            return DEFAULT_MODEL_LABELS[rawName] || autoFormatModelName(rawName);
        }
    }
    return fallback ?? '';
}

/**
 * get紧凑短名称（如 G3.8 Flash, G3.1 Pro, G3 Image, Claude 4.6），适合紧凑卡片/表格展示。
 */
export function getModelShortDisplayName(
    model: ModelDisplayNameInput | null | undefined,
    fallback?: string,
): string {
    const full = getModelDisplayName(model, fallback);
    if (!full) return fallback ?? '';
    const short = full
        .replace(/Gemini\s+/i, 'G')
        .replace(/\s*\([^)]*\)/g, '')
        .trim();
    if (/^G3\.1\b/i.test(short)) {
        return 'nano banana';
    }
    if (/^Claude\b/i.test(short)) {
        const versionMatch = short.match(/(\d+(?:\.\d+)?)/);
        if (versionMatch) {
            return `Claude ${versionMatch[1]}`;
        }
        return 'Claude';
    }
    return short;
}

/**
 * 提取model版本号（如 gemini-4-flash -> 4.0, gemini-3.8-flash -> 3.8, gemini-3-flash -> 3.0, gemini-pro-agent -> 3.1 等）
 */
export function extractModelScore(name: string): number {
    const n = name.toLowerCase();

    // 预设或特定 agent 映射基准（优先绑定已知旗舰主力映射）
    let baseVersion = 0;
    if (n === 'gemini-3-flash' || n === 'gemini-flash' || n === 'gemini-flash-agent') {
        baseVersion = 3.0;
    } else if (n === 'gemini-3-pro' || n === 'gemini-3-pro-high' || n === 'gemini-3.1-pro' || n === 'gemini-3.1-pro-high' || n === 'gemini-pro-agent' || n === 'gemini-pro') {
        baseVersion = 3.1;
    } else {
        const match = n.match(/gemini-(\d+(?:\.\d+)?)/);
        const claudeMatch = n.match(/claude-.*?-(\d+)(?:[.-](\d+))?/);

        if (match) {
            baseVersion = parseFloat(match[1]);
        } else if (claudeMatch) {
            baseVersion = parseFloat(claudeMatch[2] ? `${claudeMatch[1]}.${claudeMatch[2]}` : claudeMatch[1]);
        }
    }

    // 质量/规格梯度加权 (High / Tiered > Medium > Normal > Agent > Low/Lite)
    let tierBonus = 0.05;
    if (n.includes('xhigh') || n.includes('high') || n.includes('tiered')) {
        tierBonus = n.includes('xhigh') ? 0.09 : 0.08;
    } else if (n.includes('medium')) {
        tierBonus = 0.06;
    } else if (n.includes('agent')) {
        tierBonus = 0.05;
    } else if (n.includes('extra-low')) {
        tierBonus = -0.5; // 严厉降低辅助微弱model的优先级
    } else if (n.includes('low') || n.includes('lite')) {
        tierBonus = -0.4; // 严厉降低 Lite/Low 辅助model的权重，确保主力旗舰绝不被篡位
    }

    // 优先选择标准主力model，降低 thinking 衍生后缀的优先级，避免在卡片/列表中被 thinking 过滤器误杀
    if (!n.includes('thinking')) {
        tierBonus += 0.01;
    }
    // Claude 家族中优先以 sonnet 作为default代表model
    if (n.includes('sonnet')) {
        tierBonus += 0.02;
    }

    return baseVersion + tierBonus;
}

/**
 * 动态查找quotamodel：按类别筛选候选model，并自动选出版本最高、性能规格最强的旗舰model。
 * 完全自适应 Google AI / Gemini API 发布的任意新版本model（如 3.8, 3.9, 4.0 等）。
 */
export function findQuotaModel<T extends { name: string }>(
    models: T[] | undefined,
    category: ModelCategory,
): T | undefined {
    if (!models || models.length === 0) return undefined;

    // 动态注册观察到的所有model
    for (const m of models) {
        if (m && m.name) {
            dynamicKnownModels.add(m.name.trim().toLowerCase());
        }
    }

    // 筛选出属于该类别的所有model
    const candidates = models.filter(m => categorizeModel(m.name) === category);
    if (candidates.length === 0) return undefined;

    // 按动态算力评分降序排序，始终选中最高版本
    return candidates.sort((a, b) => extractModelScore(b.name) - extractModelScore(a.name))[0];
}

export function getModelProtectionKey(name: string): string | null {
    switch (categorizeModel(name)) {
        case 'gemini-flash': return 'gemini-3-flash';
        case 'gemini-pro': return 'gemini-3-pro-high';
        case 'gemini-flash-image': return 'gemini-3.1-flash-image';
        case 'gemini-pro-image': return 'gemini-3-pro-image';
        case 'claude': return 'claude';
        default: return null;
    }
}

/**
 * 在任意图片类别中查找第一个实际model。
 * 用于让新旧 image selector 共享同一quota槽位。
 */
export function findImageQuotaModel<T extends { name: string }>(
    models: T[] | undefined,
): T | undefined {
    if (!models || models.length === 0) return undefined;
    return models.find(m => {
        const c = categorizeModel(m.name);
        return c === 'gemini-flash-image' || c === 'gemini-pro-image';
    });
}

/** account管理 pin 列表缺省图像选择器时补入代表 Image，与仪表盘对齐。 */
export const DEFAULT_IMAGE_PIN_SELECTOR = 'gemini-3.1-flash-image';

export function ensurePinnedImageSelector(selectorIds: string[] | undefined): string[] {
    const pinned = selectorIds ? [...selectorIds] : [];
    const hasImage = pinned.some(id => {
        const category = categorizeModel(id);
        return category === 'gemini-flash-image' || category === 'gemini-pro-image';
    });
    if (hasImage) return pinned;
    pinned.push(DEFAULT_IMAGE_PIN_SELECTOR);
    return pinned;
}

export interface QuotaModelSelection<T> {
    selectorId: string;
    selectionKey: string;
    model: T | undefined;
}

export function resolveQuotaModels<T extends { name: string }>(
    models: T[] | undefined,
    selectorIds: string[],
): QuotaModelSelection<T>[] {
    if (models && models.length > 0) {
        for (const m of models) {
            if (m && m.name) {
                dynamicKnownModels.add(m.name.trim().toLowerCase());
            }
        }
    }

    const seen = new Set<string>();
    const results: QuotaModelSelection<T>[] = [];

    for (const selectorId of selectorIds) {
        const normalizedId = selectorId.trim().toLowerCase();
        const category = categorizeModel(normalizedId);

        const isImage = category === 'gemini-pro-image' || category === 'gemini-flash-image';

        // Exact-match first: a pinned id that names a discrete quota model must render
        // that model, not collapse into its category slot. Generic base buckets (like
        // gemini-3-flash or gemini-3-pro-high) upgrade to the highest available model
        // in their category (e.g., Gemini 4 Hydrogen / Carbon / Neon).
        const exact = !isImage && !isBaseQuotaBucket(normalizedId)
            ? models?.find(m => m.name.trim().toLowerCase() === normalizedId)
            : undefined;
        if (exact) {
            const selectionKey = `model:${normalizedId}`;
            if (seen.has(selectionKey)) continue;
            seen.add(selectionKey);
            results.push({ selectorId, selectionKey, model: exact });
            continue;
        }

        const selectionKey = isImage
            ? 'category:gemini-image'
            : category === 'other'
                ? `model:${normalizedId}`
                : `category:${category}`;

        if (seen.has(selectionKey)) continue;
        seen.add(selectionKey);

        const model = isImage
            ? findImageQuotaModel(models)
            : category === 'other'
                ? models?.find(m => m.name.trim().toLowerCase() === normalizedId)
                : findQuotaModel(models, category);

        results.push({ selectorId, selectionKey, model });
    }
    return results;
}
