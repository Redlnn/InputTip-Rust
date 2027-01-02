(() => {
  'use strict';

  const CAPS_ARROW_SVG =
    '<svg class="caps-svg" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">' +
    '<path d="M12 2.5L21 12h-5.2v6h-7.6v-6H3L12 2.5z"/>' +
    '<rect x="8.2" y="19.6" width="7.6" height="2.6" rx="0.6"/>' +
    '</svg>';

  const PAUSE_ICON_SVG =
    '<svg width="11" height="11" viewBox="0 0 12 12" fill="currentColor">' +
    '<rect x="2" y="1.5" width="2.8" height="9" rx="0.8"/>' +
    '<rect x="7.2" y="1.5" width="2.8" height="9" rx="0.8"/>' +
    '</svg>';

  const PLAY_ICON_SVG =
    '<svg width="11" height="11" viewBox="0 0 12 12" fill="currentColor">' +
    '<path d="M3 1.8a.6.6 0 0 1 .9-.52l6.6 4.2a.6.6 0 0 1 0 1.04l-6.6 4.2A.6.6 0 0 1 3 10.2V1.8z"/>' +
    '</svg>';

  const STATES = {
    cn:      { glyph: '中', short: '中文',     macos: '#007aff', win: '#0078d4', isCaps: false, isMulti: false },
    cn_en:   { glyph: 'a',  short: '组合英文', macos: '#3a3a3c', win: '#2a2e36', isCaps: false, isMulti: false },
    cn_caps: { glyph: 'A',  short: '组合大写', macos: '#ff9500', win: '#d46b08', isCaps: false, isMulti: false },
    en:      { glyph: 'EN', short: '纯英文',   macos: '#3a3a3c', win: '#2a2e36', isCaps: false, isMulti: true  },
    en_caps: { glyph: '',   short: '纯英大写', macos: '#ff9500', win: '#d46b08', isCaps: true,  isMulti: false },
    jp:      { glyph: 'あ', short: '日文',     macos: '#34c759', win: '#10893e', isCaps: false, isMulti: false },
    kr:      { glyph: '가', short: '韩文',     macos: '#af52de', win: '#7a38b2', isCaps: false, isMulti: false },
  };
  const STATE_KEYS = Object.keys(STATES);
  const TRUSTED_DOWNLOAD_PREFIX = 'https://github.com/Redlnn/ImeCue/releases/download/';

  function isTrustedDownloadUrl(url) {
    return typeof url === 'string' && url.startsWith(TRUSTED_DOWNLOAD_PREFIX);
  }

  // Default backdrop material per preset matches AppConfig::apply_theme_preset in src/config/mod.rs
  const PRESET_DEFAULTS = {
    macos:  { defaultMaterial: 'solid'  },
    fluent: { defaultMaterial: 'system' },
    win8:   { defaultMaterial: 'system' },
  };

  function applyBadgeVisual(el, stateKey, preset, material, onDark) {
    const state = STATES[stateKey];
    el.setAttribute('data-preset', preset);
    el.setAttribute('data-material', material);
    el.classList.toggle('on-dark', Boolean(onDark));
    el.classList.toggle('is-multi', state.isMulti);

    if (material === 'solid') {
      el.style.backgroundColor = preset === 'macos' ? state.macos : state.win;
    } else {
      el.style.backgroundColor = '';
    }

    if (state.isCaps) {
      if (!el.firstElementChild) {
        el.innerHTML = CAPS_ARROW_SVG;
      }
    } else if (el.firstElementChild || el.textContent !== state.glyph) {
      el.textContent = state.glyph;
    }
  }

  // =========================================================================
  // 1. Light / Dark Theme Toggle
  // =========================================================================
  const root = document.documentElement;
  const themeBtn = document.getElementById('themeToggle');
  const darkMql = window.matchMedia('(prefers-color-scheme: dark)');

  try {
    const savedTheme = localStorage.getItem('imecue-web-theme');
    if (savedTheme === 'light' || savedTheme === 'dark') {
      root.setAttribute('data-theme', savedTheme);
    }
  } catch (_) {}

  function isSiteDark() {
    const mode = root.getAttribute('data-theme');
    if (mode === 'dark') return true;
    if (mode === 'light') return false;
    return darkMql.matches;
  }

  themeBtn.addEventListener('click', () => {
    const next = isSiteDark() ? 'light' : 'dark';
    root.setAttribute('data-theme', next);
    try {
      localStorage.setItem('imecue-web-theme', next);
    } catch (_) {}
    renderHeroDock();
    renderHeroActiveBadge();
  });

  darkMql.addEventListener('change', () => {
    renderHeroDock();
    renderHeroActiveBadge();
  });

  // =========================================================================
  // 2. Hero Live Caret Playground
  // =========================================================================
  const demoInput = document.getElementById('demoInput');
  const caretMirror = document.getElementById('caretMirror');
  const liveBadge = document.getElementById('liveBadge');
  const liveBadgeChip = document.getElementById('liveBadgeChip');
  const stateButtons = Array.from(document.querySelectorAll('.state-btn'));
  const dockBadges = Array.from(document.querySelectorAll('[data-dock-badge]'));
  const heroStyleButtons = Array.from(document.querySelectorAll('[data-hero-style]'));

  let currentState = 'cn';
  let currentHeroStyle = 'macos';
  let typingTimer = null;
  let userMovedCaret = false;
  let autoPlay = !window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  let autoTimer = null;
  let heroVisible = true;
  let resizeRaf = 0;

  function updateBadgePosition() {
    const pos = userMovedCaret
      ? (demoInput.selectionStart ?? demoInput.value.length)
      : demoInput.value.length;
    caretMirror.textContent = demoInput.value.slice(0, pos);
    const maxX = Math.max(0, demoInput.clientWidth - 48);
    const x = Math.min(caretMirror.offsetWidth, maxX);
    liveBadge.style.setProperty('--badge-x', `${x}px`);
  }

  // Update the 7 dock chips only when preset or site theme changes (not on every 2.6s tick).
  function renderHeroDock() {
    const material = PRESET_DEFAULTS[currentHeroStyle].defaultMaterial;
    const onDark = isSiteDark();
    dockBadges.forEach((chip) => {
      applyBadgeVisual(chip, chip.dataset.dockBadge, currentHeroStyle, material, onDark);
    });
  }

  // Update only the floating badge + active button state (zero forced layout/reflow).
  function renderHeroActiveBadge() {
    const material = PRESET_DEFAULTS[currentHeroStyle].defaultMaterial;
    applyBadgeVisual(liveBadgeChip, currentState, currentHeroStyle, material, isSiteDark());
    stateButtons.forEach((btn) => {
      btn.setAttribute('aria-pressed', String(btn.dataset.state === currentState));
    });
  }

  stateButtons.forEach((btn) => {
    btn.addEventListener('click', () => {
      currentState = btn.dataset.state;
      liveBadge.classList.remove('is-hidden-typing');
      renderHeroActiveBadge();
    });
  });

  heroStyleButtons.forEach((btn) => {
    btn.addEventListener('click', () => {
      currentHeroStyle = btn.dataset.heroStyle;
      heroStyleButtons.forEach((b) => b.setAttribute('aria-pressed', String(b === btn)));
      liveBadge.classList.remove('is-hidden-typing');
      renderHeroDock();
      renderHeroActiveBadge();
    });
  });

  demoInput.addEventListener('input', () => {
    userMovedCaret = true;
    updateBadgePosition();
    liveBadge.classList.add('is-hidden-typing');
    clearTimeout(typingTimer);
    typingTimer = setTimeout(() => {
      liveBadge.classList.remove('is-hidden-typing');
      renderHeroActiveBadge();
    }, 620);
  });

  demoInput.addEventListener('click', () => {
    userMovedCaret = true;
    updateBadgePosition();
  });

  // Only reposition on caret-navigation keys (avoid double reflow with `input` on normal typing).
  demoInput.addEventListener('keyup', (e) => {
    if (
      e.key === 'ArrowLeft' ||
      e.key === 'ArrowRight' ||
      e.key === 'ArrowUp' ||
      e.key === 'ArrowDown' ||
      e.key === 'Home' ||
      e.key === 'End'
    ) {
      userMovedCaret = true;
      updateBadgePosition();
    }
  });

  window.addEventListener(
    'resize',
    () => {
      if (resizeRaf) return;
      resizeRaf = requestAnimationFrame(() => {
        resizeRaf = 0;
        updateBadgePosition();
      });
    },
    { passive: true }
  );

  // WCAG 2.2.2 Pause / Play control
  const autoBtn = document.getElementById('autoPlayToggle');
  const autoIcon = document.getElementById('autoPlayIcon');
  const autoText = document.getElementById('autoPlayText');

  function syncAutoBtn() {
    autoIcon.innerHTML = autoPlay ? PAUSE_ICON_SVG : PLAY_ICON_SVG;
    autoText.textContent = autoPlay ? '暂停' : '演示';
  }

  function syncAutoCycle() {
    clearInterval(autoTimer);
    autoTimer = null;
    if (!autoPlay || document.hidden || !heroVisible) return;
    autoTimer = setInterval(() => {
      if (document.activeElement === demoInput) return;
      const nextIdx = (STATE_KEYS.indexOf(currentState) + 1) % STATE_KEYS.length;
      currentState = STATE_KEYS[nextIdx];
      renderHeroActiveBadge();
    }, 2600);
  }

  document.addEventListener('visibilitychange', syncAutoCycle);
  if (typeof IntersectionObserver !== 'undefined' && demoInput) {
    const heroObserver = new IntersectionObserver(
      (entries) => {
        heroVisible = entries.some((entry) => entry.isIntersecting);
        syncAutoCycle();
      },
      { threshold: 0.05 }
    );
    heroObserver.observe(demoInput);
  }

  autoBtn.addEventListener('click', () => {
    autoPlay = !autoPlay;
    syncAutoBtn();
    syncAutoCycle();
  });

  syncAutoBtn();
  renderHeroDock();
  renderHeroActiveBadge();
  updateBadgePosition();
  syncAutoCycle();

  // =========================================================================
  // 3. Appearance Studio (Accessible Tabs + Material & Backdrop Switches)
  // =========================================================================
  const tabs = Array.from(document.querySelectorAll('#studio [role="tab"]'));
  const studioStage = document.getElementById('studioStage');
  const studioGallery = document.getElementById('studioGallery');
  const materialBtns = Array.from(document.querySelectorAll('[data-material-mode]'));
  const canvasBtns = Array.from(document.querySelectorAll('[data-canvas-tone]'));

  let studioPreset = 'macos';
  let studioMaterial = PRESET_DEFAULTS.macos.defaultMaterial;
  let studioTone = 'light';

  // Mount the 7 studio swatches once so tab/material/tone switches update in place and preserve
  // `.badge-chip` CSS transitions without rebuilding DOM nodes on every click.
  const studioChips = STATE_KEYS.map((key) => {
    const wrap = document.createElement('div');
    wrap.className = 'studio-swatch';

    const chip = document.createElement('span');
    chip.className = 'badge-chip';

    const caption = document.createElement('small');
    caption.textContent = STATES[key].short;

    wrap.appendChild(chip);
    wrap.appendChild(caption);
    studioGallery.appendChild(wrap);
    return { key, chip };
  });

  function syncStudioControls() {
    materialBtns.forEach((b) => {
      b.setAttribute('aria-pressed', String(b.dataset.materialMode === studioMaterial));
    });
    canvasBtns.forEach((b) => {
      b.setAttribute('aria-pressed', String(b.dataset.canvasTone === studioTone));
    });
  }

  function renderStudio() {
    const onDark = studioTone === 'dark';
    studioStage.className = `studio-stage ${onDark ? 'surface-dark' : 'surface-light'}`;
    studioChips.forEach(({ key, chip }) => {
      applyBadgeVisual(chip, key, studioPreset, studioMaterial, onDark);
    });
    syncStudioControls();
  }

  function selectTab(tab) {
    studioPreset = tab.dataset.preset;
    studioMaterial = PRESET_DEFAULTS[studioPreset].defaultMaterial;
    tabs.forEach((t) => {
      const active = t === tab;
      t.setAttribute('aria-selected', String(active));
      t.tabIndex = active ? 0 : -1;
    });
    studioStage.setAttribute('aria-labelledby', tab.id);
    renderStudio();
  }

  tabs.forEach((tab, idx) => {
    tab.tabIndex = idx === 0 ? 0 : -1;
    tab.addEventListener('click', () => selectTab(tab));
    tab.addEventListener('keydown', (e) => {
      let nextIdx = idx;
      if (e.key === 'ArrowRight') nextIdx = (idx + 1) % tabs.length;
      else if (e.key === 'ArrowLeft') nextIdx = (idx - 1 + tabs.length) % tabs.length;
      else if (e.key === 'Home') nextIdx = 0;
      else if (e.key === 'End') nextIdx = tabs.length - 1;
      else return;
      e.preventDefault();
      tabs[nextIdx].focus();
      selectTab(tabs[nextIdx]);
    });
  });

  materialBtns.forEach((btn) => {
    btn.addEventListener('click', () => {
      studioMaterial = btn.dataset.materialMode;
      renderStudio();
    });
  });

  canvasBtns.forEach((btn) => {
    btn.addEventListener('click', () => {
      studioTone = btn.dataset.canvasTone;
      renderStudio();
    });
  });

  renderStudio();

  // =========================================================================
  // 4. Release Metadata Sync (Static release.json first -> GitHub API fallback)
  // =========================================================================
  function formatMB(bytes) {
    if (!Number.isFinite(bytes) || bytes <= 0) return null;
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  }

  function applyAssetMetadata(kind, linkId, asset) {
    if (!asset || !isTrustedDownloadUrl(asset.url)) return false;
    const link = document.getElementById(linkId);
    if (link) link.href = asset.url;
    const size = formatMB(asset.size);
    if (size) {
      document.querySelectorAll(`[data-size="${kind}"]`).forEach((el) => {
        el.textContent = size;
        el.hidden = false;
      });
      const meta = document.querySelector(`[data-meta="${kind}"]`);
      if (meta && asset.name) {
        meta.textContent = `${asset.name} · ${size}`;
      }
    }
    return true;
  }

  function applyReleaseMetadata(data) {
    if (!data || typeof data !== 'object') return false;
    let applied = false;

    if (typeof data.tag === 'string' && data.tag) {
      const badge = document.getElementById('releaseBadge');
      if (badge) {
        badge.textContent = `${data.tag} · Windows 10 / 11 · Rust 原生`;
      }
      applied = true;
    }

    applied = applyAssetMetadata('setup', 'downloadSetupLink', data.setup) || applied;
    applied = applyAssetMetadata('portable', 'downloadPortableLink', data.portable) || applied;
    return applied;
  }

  async function hydrateLatestRelease() {
    if (window.location.protocol === 'file:') return;

    // 1) Prefer same-origin release.json generated during deploy (0 rate limits).
    // If the build emitted `{ generated: true, tag: null }`, short-circuit without hitting GitHub API.
    try {
      const localRes = await fetch('./release.json', { cache: 'no-cache' });
      if (localRes.ok) {
        const localData = await localRes.json();
        if (applyReleaseMetadata(localData) || localData?.generated === true) return;
      }
    } catch (_) {}

    // 2) Graceful fallback to live GitHub Releases API (e.g. local preview or non-Pages host)
    try {
      const res = await fetch('https://api.github.com/repos/Redlnn/ImeCue/releases/latest', {
        headers: { Accept: 'application/vnd.github+json' },
      });
      if (!res.ok) return;
      const rel = await res.json();
      const assets = Array.isArray(rel.assets) ? rel.assets : [];
      const setupAsset = assets.find((a) => /setup.*\.exe$/i.test(a.name));
      const portableAsset = assets.find((a) => /portable.*\.zip$/i.test(a.name));

      applyReleaseMetadata({
        tag: rel.tag_name || null,
        setup: setupAsset
          ? { name: setupAsset.name, size: setupAsset.size, url: setupAsset.browser_download_url }
          : null,
        portable: portableAsset
          ? { name: portableAsset.name, size: portableAsset.size, url: portableAsset.browser_download_url }
          : null,
      });
    } catch (_) {
      // Static links to GitHub Releases remain intact
    }
  }

  hydrateLatestRelease();

  // =========================================================================
  // 5. Scroll Reveal Fallback (Modern Web Guidance)
  // =========================================================================
  if (
    !CSS.supports('(animation-timeline: view()) and (animation-range: entry)') &&
    window.matchMedia('(prefers-reduced-motion: no-preference)').matches
  ) {
    const items = document.querySelectorAll('.reveal');
    items.forEach((el) => {
      el.style.opacity = '0';
      el.style.transform = 'translateY(18px)';
      el.style.transition = 'opacity 0.5s ease, transform 0.5s cubic-bezier(0.22, 1, 0.36, 1)';
    });

    const io = new IntersectionObserver(
      (entries) => {
        entries.forEach((entry) => {
          if (entry.isIntersecting) {
            const el = entry.target;
            el.style.opacity = '1';
            el.style.transform = 'translateY(0)';
            el.addEventListener(
              'transitionend',
              () => {
                el.style.transform = '';
                el.style.transition = '';
              },
              { once: true }
            );
            io.unobserve(el);
          }
        });
      },
      { threshold: 0.12 }
    );

    items.forEach((el) => io.observe(el));
  }
})();
