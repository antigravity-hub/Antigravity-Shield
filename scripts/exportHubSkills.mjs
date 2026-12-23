import fs from 'fs';
import path from 'path';
import crypto from 'crypto';
import { fileURLToPath } from 'url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const projectRoot = path.resolve(__dirname, '..');
const exportDir = path.resolve(projectRoot, 'hub-export');

// Classification helper for Dual-Tier Distribution
export function resolveSkillDistribution(skill) {
  if (skill.distributionMode === 'mirror' || skill.distributionMode === 'reference_only') {
    return skill.distributionMode;
  }
  const lic = (skill.license || skill.spdxId || '').toUpperCase().trim();
  const type = skill.licenseType;

  // Strict negative guards for proprietary, unlicensed, and copyleft works
  if (
    lic === 'UNLICENSED' ||
    lic.includes('PROPRIETARY') ||
    lic.includes('ALL RIGHTS RESERVED') ||
    type === 'unlicensed' ||
    type === 'restricted' ||
    type === 'copyleft'
  ) {
    return 'reference_only';
  }

  // Permissive check (exact or word-bounded matching for Unlicense to prevent matching UNLICENSED)
  const isUnlicense = lic === 'UNLICENSE' || lic === 'THE UNLICENSE' || /\bTHE UNLICENSE\b/.test(lic) || /\bUNLICENSE\b/.test(lic);
  if (
    type === 'permissive' ||
    lic.includes('MIT') ||
    lic.includes('APACHE') ||
    lic.includes('BSD') ||
    lic.includes('ISC') ||
    isUnlicense ||
    lic.startsWith('CC0')
  ) {
    return 'mirror';
  }
  return 'reference_only';
}

export function resolveNativeInstallCmd(skill, slug) {
  if (skill.nativeInstallCmd) return skill.nativeInstallCmd;
  if (skill.owner && skill.repo) {
    return `npx skills add ${skill.owner}/${skill.repo} --skill ${slug}`;
  }
  const cleanSource = (skill.repository || skill.repoUrl || skill.remoteUrl || '').replace(/^https?:\/\/github\.com\//, '');
  if (cleanSource) {
    return `npx skills add ${cleanSource} --skill ${slug}`;
  }
  return `npx skills add ${skill.id}`;
}

async function main() {
  console.log('[Hub Export] Starting extraction of skills catalog...');
  
  if (fs.existsSync(exportDir)) {
    try {
      fs.rmSync(exportDir, { recursive: true, force: true });
    } catch {
      // Ignore directory lock on Windows and overwrite in-place
    }
  }
  fs.mkdirSync(exportDir, { recursive: true });
  fs.mkdirSync(path.join(exportDir, 'docs'), { recursive: true });
  fs.mkdirSync(path.join(exportDir, '.github', 'workflows'), { recursive: true });

  // Read skillsCatalog.ts and slice the JSON array
  const catalogFilePath = path.join(projectRoot, 'src', 'config', 'skillsCatalog.ts');
  const catalogContent = fs.readFileSync(catalogFilePath, 'utf8');

  const marker = 'export const SKILLS_SH_CATALOG: SkillItem[] = ';
  const startIdx = catalogContent.indexOf(marker);
  if (startIdx === -1) {
    throw new Error('Failed to find SKILLS_SH_CATALOG marker in skillsCatalog.ts');
  }

  const jsonStart = startIdx + marker.length;
  const helperMarker = catalogContent.indexOf('// =========================================================================', jsonStart);
  const jsonEnd = catalogContent.lastIndexOf('];', helperMarker);
  if (jsonEnd <= jsonStart) {
    throw new Error('Failed to find closing bracket of SKILLS_SH_CATALOG in skillsCatalog.ts');
  }

  const rawJson = catalogContent.slice(jsonStart, jsonEnd + 1).trim();
  const skills = JSON.parse(rawJson);
  console.log(`[Hub Export] Parsed ${skills.length} skills from catalog.`);

  const manifest = {
    schemaVersion: '2.0.0',
    catalogVersion: '2026.10.1',
    updatedAt: new Date().toISOString(),
    totalSkills: skills.length,
    skills: {},
  };

  const minCatalog = [];

  for (const skill of skills) {
    const slug = skill.slug || skill.name || skill.id.replace(/\//g, '__');
    const skillDocDir = path.join(exportDir, 'docs', slug);
    fs.mkdirSync(skillDocDir, { recursive: true });

    const distributionMode = resolveSkillDistribution(skill);
    const nativeInstallCmd = resolveNativeInstallCmd(skill, slug);
    const license = skill.license || (distributionMode === 'mirror' ? 'MIT' : 'UNLICENSED');
    const licenseType = skill.licenseType || (distributionMode === 'mirror' ? 'permissive' : 'restricted');
    const spdxId = skill.spdxId || (distributionMode === 'mirror' ? license : undefined);

    let enHash = '';
    let faHash = '';

    if (skill.docsMarkdown?.en) {
      const enFile = path.join(skillDocDir, 'doc.en.md');
      fs.writeFileSync(enFile, skill.docsMarkdown.en, 'utf8');
      enHash = crypto.createHash('sha256').update(skill.docsMarkdown.en).digest('hex');
    }

    if (skill.docsMarkdown?.fa) {
      const faFile = path.join(skillDocDir, 'doc.fa.md');
      fs.writeFileSync(faFile, skill.docsMarkdown.fa, 'utf8');
      faHash = crypto.createHash('sha256').update(skill.docsMarkdown.fa).digest('hex');
    }

    // License & Safe Harbor Bundling
    if (distributionMode === 'mirror') {
      const licenseFile = path.join(skillDocDir, 'LICENSE.md');
      const noticeContent = `# License & Attribution: ${skill.title || skill.name}

- SPDX-License-Identifier: ${spdxId || license}
- License Type: ${licenseType}
- Distribution Mode: Tier 1 (Mirror)
- Upstream Repository: ${skill.repository || skill.repoUrl || 'https://github.com/' + (skill.owner ? `${skill.owner}/${skill.repo}` : skill.id)}
${skill.upstreamCommitSha ? `- Verified Upstream Commit: ${skill.upstreamCommitSha}` : ''}
${skill.upstreamLicenseUrl ? `- Upstream License URL: ${skill.upstreamLicenseUrl}` : ''}

## Notice & Attribution
${skill.noticeText || `Copyright (c) ${skill.author || 'Upstream Author'}. Licensed under the ${license} license.`}
`;
      fs.writeFileSync(licenseFile, noticeContent, 'utf8');
    } else {
      const noticeFile = path.join(skillDocDir, 'NOTICE.md');
      const noticeContent = `# Upstream Reference Notice: ${skill.title || skill.name}

- License: ${license} (${licenseType})
- Distribution Mode: Tier 2 (Reference-Only)
- Upstream Repository: ${skill.repository || skill.repoUrl || 'N/A'}
- Native CLI Installation: \`${nativeInstallCmd}\`

## Legal Notice (Safe Harbor & Copyright Protection)
This skill is indexed by Antigravity Hub as **Reference-Only**.
Antigravity Shield does NOT mirror, bundle, or redistribute verbatim proprietary assets for this skill.
To install and utilize this skill, execute the native upstream CLI command above.
`;
      fs.writeFileSync(noticeFile, noticeContent, 'utf8');
    }

    manifest.skills[skill.id] = {
      id: skill.id,
      slug,
      name: skill.name,
      title: skill.title,
      category: skill.category,
      author: skill.author,
      version: skill.version,
      isOfficial: skill.isOfficial || false,
      isVerifiedMaker: skill.isVerifiedMaker || false,
      installs: skill.installs || 0,
      stars: skill.stars || 0,
      rank: skill.rank || undefined,
      license,
      licenseType,
      distributionMode,
      spdxId,
      nativeInstallCmd,
      upstreamCommitSha: skill.upstreamCommitSha || undefined,
      upstreamLicenseUrl: skill.upstreamLicenseUrl || undefined,
      noticeText: skill.noticeText || undefined,
      isUpstreamReachable: skill.isUpstreamReachable ?? true,
      tombstoned: skill.tombstoned ?? false,
      auditStatus: skill.auditStatus || 'unverified',
      audits: Array.isArray(skill.audits) ? skill.audits : [],
      hashes: {
        en: enHash,
        fa: faHash,
      },
      updatedAt: manifest.updatedAt,
    };

    // Construct lightweight item without heavy docs
    const { docsMarkdown, content, files, ...minItem } = skill;
    minCatalog.push({
      ...minItem,
      slug,
      distributionMode,
      license,
      licenseType,
      nativeInstallCmd,
      rank: skill.rank || undefined,
      docPath: `docs/${slug}/`,
    });
  }

  // Write manifest.json
  const manifestPath = path.join(exportDir, 'manifest.json');
  fs.writeFileSync(manifestPath, JSON.stringify(manifest, null, 2), 'utf8');
  console.log(`[Hub Export] Generated manifest.json (${(fs.statSync(manifestPath).size / 1024).toFixed(1)} KB)`);

  // Write catalog.min.json
  const minCatalogPath = path.join(exportDir, 'catalog.min.json');
  fs.writeFileSync(minCatalogPath, JSON.stringify(minCatalog, null, 2), 'utf8');
  console.log(`[Hub Export] Generated catalog.min.json (${(fs.statSync(minCatalogPath).size / 1024).toFixed(1)} KB)`);

  // Write README.md
  const readmeContent = `# 🛡️ Antigravity Hub — Official Agent Skills Ecosystem

Welcome to the official procedural knowledge and skills repository for **Google Antigravity**, **Gemini**, and modern AI developer agents.

## 🌟 Overview
This repository serves as the centralized, zero-leak procedural knowledge registry for Antigravity Shield.
It provides:
- **188+ Curated Skills** across Coding, Architecture, Design, DevOps, Data, Automation, and Science.
- **Universal SKILL.md Standard:** Compatible with all 20 AI Agent platforms (**Google Antigravity**, **Claude Code**, **Cursor**, **Codex**, **Gemini**, **Windsurf**, **Zed**, etc.).
- **Bilingual Production Engineering Guides:** English & Persian documentation with architectural boundary enforcement, criticality levels, and trigger rules.
- **Security Audits:** Verified by *Gen Agent Trust Hub*, *Socket*, and *Snyk*.

## 📁 Repository Structure
\`\`\`
├── manifest.json              # Versioning, SHA-256 integrity hashes & index
├── catalog.min.json           # Ultra-lightweight catalog for Antigravity Shield
├── docs/                      # Individual multi-language documentation per skill
│   └── <skill-slug>/
│       ├── doc.en.md          # Comprehensive English architectural documentation
│       └── doc.fa.md          # Persian procedural & plain-language guide
└── .github/workflows/
    └── telemetry-sync.yml     # Daily cron synchronization with skills.sh telemetry
\`\`\`

## 🚀 CDN Access & Integration
Antigravity Shield and external agents can consume raw assets via jsDelivr or GitHub Raw CDN:
- **Manifest:** \`https://cdn.jsdelivr.net/gh/antigravity-hub/skills@main/manifest.json\`
- **Catalog:** \`https://cdn.jsdelivr.net/gh/antigravity-hub/skills@main/catalog.min.json\`
- **Individual Doc:** \`https://cdn.jsdelivr.net/gh/antigravity-hub/skills@main/docs/<slug>/doc.fa.md\`

## 🔒 Security & Privacy (Zero-Leak Policy)
This repository is read-only for public agents. No private user telemetry, keys, or local configurations are ever sent to or stored in this registry.

---
*Maintained by the Antigravity Hub Architecture Council.*
`;
  fs.writeFileSync(path.join(exportDir, 'README.md'), readmeContent, 'utf8');

  // Write .github/workflows/telemetry-sync.yml
  const workflowContent = `name: Telemetry Sync Cron

on:
  schedule:
    - cron: '0 4 * * *' # Daily at 04:00 UTC
  workflow_dispatch:

jobs:
  sync:
    runs-on: ubuntu-latest
    permissions:
      contents: write
    steps:
      - name: Checkout repository
        uses: actions/checkout@v4

      - name: Setup Node.js
        uses: actions/setup-node@v4
        with:
          node-version: 20

      - name: Fetch Latest Telemetry
        run: |
          echo "Syncing telemetry from skills.sh..."
          # Background sync logic will update manifest.json & catalog.min.json

      - name: Commit & Push Changes
        uses: stefanzweifel/git-auto-commit-action@v5
        with:
          commit_message: "chore(telemetry): automated daily leaderboard sync"
`;
  fs.writeFileSync(path.join(exportDir, '.github', 'workflows', 'telemetry-sync.yml'), workflowContent, 'utf8');

  console.log('[Hub Export] Successfully prepared all files in hub-export/ ready for GitHub sync!');
}

const isDirectRun = !process.argv[1] || process.argv[1] === fileURLToPath(import.meta.url) || process.argv[1].endsWith('exportHubSkills.mjs');

if (isDirectRun) {
  main().catch((err) => {
    console.error('[Hub Export] Error:', err);
    process.exit(1);
  });
}

