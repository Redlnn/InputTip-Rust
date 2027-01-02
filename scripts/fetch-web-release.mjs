import { writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = dirname(fileURLToPath(import.meta.url));
const outPath = resolve(__dirname, '..', 'web', 'release.json');
const repo = process.env.GITHUB_REPO || 'Redlnn/ImeCue';

async function main() {
  const headers = {
    Accept: 'application/vnd.github+json',
    'User-Agent': 'ImeCue-Cloudflare-Pages-Build',
  };
  if (process.env.GITHUB_TOKEN) {
    headers.Authorization = `Bearer ${process.env.GITHUB_TOKEN}`;
  }

  try {
    const res = await fetch(`https://api.github.com/repos/${repo}/releases/latest`, { headers });
    if (!res.ok) {
      console.log(`GitHub Releases API returned HTTP ${res.status}; writing empty web/release.json.`);
      writeFileSync(outPath, '{}\n', 'utf8');
      return;
    }

    const rel = await res.json();
    const assets = Array.isArray(rel.assets) ? rel.assets : [];
    const setupAsset = assets.find((a) => /setup.*\.exe$/i.test(a.name));
    const portableAsset = assets.find((a) => /portable.*\.zip$/i.test(a.name));

    const payload = {
      tag: rel.tag_name || null,
      url: rel.html_url || null,
      setup: setupAsset
        ? {
            name: setupAsset.name,
            size: setupAsset.size,
            url: setupAsset.browser_download_url,
          }
        : null,
      portable: portableAsset
        ? {
            name: portableAsset.name,
            size: portableAsset.size,
            url: portableAsset.browser_download_url,
          }
        : null,
    };

    writeFileSync(outPath, JSON.stringify(payload, null, 2) + '\n', 'utf8');
    console.log('Generated web/release.json:', JSON.stringify(payload));
  } catch (err) {
    console.warn('Failed to fetch latest release metadata; writing empty fallback:', err?.message || err);
    writeFileSync(outPath, '{}\n', 'utf8');
  }
}

main();
