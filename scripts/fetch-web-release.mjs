import { writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = dirname(fileURLToPath(import.meta.url));
const outPath = resolve(__dirname, '..', 'web', 'release.json');
const REPO_PATTERN = /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/;
const repo = process.env.GITHUB_REPO || 'Redlnn/ImeCue';

if (!REPO_PATTERN.test(repo)) {
  throw new Error(`Invalid GITHUB_REPO format: ${repo}`);
}

const TRUSTED_DOWNLOAD_PREFIX = `https://github.com/${repo}/releases/download/`;
const EMPTY_SENTINEL = JSON.stringify({ generated: true, tag: null }, null, 2) + '\n';

function sanitizeAsset(asset) {
  if (!asset || typeof asset.browser_download_url !== 'string') return null;
  if (!asset.browser_download_url.startsWith(TRUSTED_DOWNLOAD_PREFIX)) return null;
  return {
    name: asset.name,
    size: asset.size,
    url: asset.browser_download_url,
  };
}

async function main() {
  const headers = {
    Accept: 'application/vnd.github+json',
    'User-Agent': 'ImeCue-Cloudflare-Pages-Build',
  };
  if (process.env.GITHUB_TOKEN) {
    headers.Authorization = `Bearer ${process.env.GITHUB_TOKEN}`;
  }

  try {
    const res = await fetch(`https://api.github.com/repos/${repo}/releases/latest`, {
      headers,
      signal: AbortSignal.timeout(15_000),
    });
    if (!res.ok) {
      console.log(`GitHub Releases API returned HTTP ${res.status}; writing empty sentinel web/release.json.`);
      writeFileSync(outPath, EMPTY_SENTINEL, 'utf8');
      return;
    }

    const rel = await res.json();
    const assets = Array.isArray(rel.assets) ? rel.assets : [];
    const setupAsset = assets.find((a) => /setup.*\.exe$/i.test(a.name));
    const portableAsset = assets.find((a) => /portable.*\.zip$/i.test(a.name));

    const payload = {
      generated: true,
      tag: rel.tag_name || null,
      setup: sanitizeAsset(setupAsset),
      portable: sanitizeAsset(portableAsset),
    };

    writeFileSync(outPath, JSON.stringify(payload, null, 2) + '\n', 'utf8');
    console.log('Generated web/release.json:', JSON.stringify(payload));
  } catch (err) {
    console.warn('Failed to fetch latest release metadata; writing empty sentinel:', err?.message || err);
    writeFileSync(outPath, EMPTY_SENTINEL, 'utf8');
  }
}

main();
