import { detectPlatform } from './os-detect.js';
import { initTheme } from './theme.js';
import { initMobileNav } from './mobile-nav.js';

// Reasonix site — vanilla interactions for the continuation build.
// No network calls: every interaction is local to the page.
(function () {
  initTheme();
  initMobileNav();

  const motionOK = () =>
    document.body.dataset.motion === 'rich' &&
    !window.matchMedia('(prefers-reduced-motion: reduce)').matches;

  /* Sticky nav shadow */
  const nav = document.querySelector('.nav');
  if (nav) {
    const sync = () => {
      const scrolled = window.scrollY > 12;
      if (nav.classList.contains('scrolled') !== scrolled) nav.classList.toggle('scrolled', scrolled);
    };
    window.addEventListener('scroll', sync, { passive: true });
    requestAnimationFrame(sync);
  }

  /* Terminal playback */
  const term = document.querySelector('.term');
  const lines = Array.from(document.querySelectorAll('.term-body .tl'));
  let played = false;
  const playTerm = () => {
    if (played) return;
    played = true;
    const fire = () => document.dispatchEvent(new CustomEvent('rx:term-played'));
    if (!motionOK()) {
      lines.forEach((l) => l.classList.add('on'));
      fire();
      return;
    }
    lines.forEach((l, i) => setTimeout(() => l.classList.add('on'), 350 + i * 520));
    setTimeout(fire, 350 + Math.max(0, lines.length - 2) * 520);
  };

  /* Reveal-on-scroll. IntersectionObserver keeps geometry reads out of the
     load task; the previous sweep forced a full-document layout at startup. */
  const revealEls = Array.from(document.querySelectorAll('.reveal'));
  if (revealEls.length) {
    if ('IntersectionObserver' in window) {
      /* Observe section containers, not every card: this keeps the observer
         from forcing skipped content-visibility sections to render. */
      const groups = new Map();
      revealEls.forEach((el) => {
        const host = el.closest('section, .cta, .site-foot') || el;
        if (!groups.has(host)) groups.set(host, []);
        groups.get(host).push(el);
      });
      const revealObserver = new IntersectionObserver((entries) => {
        entries.forEach((entry) => {
          if (!entry.isIntersecting) return;
          (groups.get(entry.target) || [entry.target]).forEach((el) => el.classList.add('in'));
          revealObserver.unobserve(entry.target);
        });
      }, { rootMargin: '0px 0px -6% 0px', threshold: 0.01 });
      groups.forEach((_, host) => revealObserver.observe(host));
    } else {
      revealEls.forEach((el) => el.classList.add('in'));
    }
  }

  if (term) {
    if ('IntersectionObserver' in window) {
      const termObserver = new IntersectionObserver((entries) => {
        if (!entries.some((entry) => entry.isIntersecting)) return;
        termObserver.disconnect();
        playTerm();
      }, { threshold: 0.45 });
      termObserver.observe(term);
    } else {
      playTerm();
    }
  }

  /* Copy buttons: one code path for every [data-copy] on the site. */
  const status = document.getElementById('rx-status');
  document.querySelectorAll('[data-copy]').forEach((button) => {
    const original = button.textContent;
    button.addEventListener('click', async () => {
      const value = button.getAttribute('data-copy') || '';
      let ok = false;
      try {
        await navigator.clipboard.writeText(value);
        ok = true;
      } catch {
        const area = document.createElement('textarea');
        area.value = value;
        area.setAttribute('readonly', '');
        area.style.position = 'fixed';
        area.style.opacity = '0';
        document.body.appendChild(area);
        area.select();
        try { ok = document.execCommand('copy'); } catch { ok = false; }
        area.remove();
      }
      button.classList.toggle('copied', ok);
      button.textContent = ok ? 'Copied' : 'Copy failed';
      if (status) status.textContent = ok ? '已复制到剪贴板' : '复制失败，请手动选择命令';
      setTimeout(() => {
        button.classList.remove('copied');
        button.textContent = original;
        if (status) status.textContent = '';
      }, 1600);
    });
  });

  /* Install tabs (macOS / Linux / Windows) */
  const ipTabs = Array.from(document.querySelectorAll('[data-ip-tab]'));
  const ipPanes = Array.from(document.querySelectorAll('[data-ip-pane]'));
  const activateIp = (name) => {
    ipTabs.forEach((tab) => {
      const active = tab.dataset.ipTab === name;
      tab.classList.toggle('active', active);
      tab.setAttribute('aria-selected', active ? 'true' : 'false');
      tab.tabIndex = active ? 0 : -1;
    });
    ipPanes.forEach((pane) => {
      const active = pane.dataset.ipPane === name;
      pane.classList.toggle('active', active);
      pane.hidden = !active;
    });
  };
  ipTabs.forEach((tab) => {
    tab.addEventListener('click', () => activateIp(tab.dataset.ipTab));
    tab.addEventListener('keydown', (event) => {
      const index = ipTabs.indexOf(tab);
      let next = -1;
      if (event.key === 'ArrowRight' || event.key === 'ArrowDown') next = (index + 1) % ipTabs.length;
      else if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') next = (index - 1 + ipTabs.length) % ipTabs.length;
      else if (event.key === 'Home') next = 0;
      else if (event.key === 'End') next = ipTabs.length - 1;
      if (next < 0) return;
      event.preventDefault();
      activateIp(ipTabs[next].dataset.ipTab);
      ipTabs[next].focus();
    });
  });
  if (ipTabs.length) {
    const platform = detectPlatform(navigator.userAgent, navigator.maxTouchPoints || 0);
    if (platform.os && ipTabs.some((t) => t.dataset.ipTab === platform.os)) activateIp(platform.os);
  }

  /* Keep the language switch on the same anchor. */
  if (window.location.hash) {
    document.querySelectorAll('[data-lang-link]').forEach((link) => {
      if (!link.getAttribute('href')) return;
      link.setAttribute('href', link.getAttribute('href') + window.location.hash);
    });
  }

  /* Docs table of contents: highlight the section in view. */
  const tocLinks = Array.from(document.querySelectorAll('.doc-toc a'));
  const tocWanted = window.matchMedia('(min-width: 761px)').matches;
  if (tocWanted && tocLinks.length && 'IntersectionObserver' in window) {
    const targets = tocLinks
      .map((link) => document.getElementById(decodeURIComponent(link.hash.slice(1))))
      .filter(Boolean);
    const observer = new IntersectionObserver((entries) => {
      entries.forEach((entry) => {
        if (!entry.isIntersecting) return;
        tocLinks.forEach((l) => l.classList.toggle('active', l.hash === `#${entry.target.id}`));
      });
    }, { rootMargin: '-90px 0px -70% 0px', threshold: 0 });
    targets.forEach((t) => observer.observe(t));
  }
  /* Deep links: content-visibility keeps estimated heights, which makes the
     browser land short of a far target. Render everything, then correct the
     scroll so the heading sits just below the fixed header. */
  const settleHash = () => {
    if (!window.location.hash) {
      document.documentElement.classList.remove('anchored');
      return;
    }
    document.documentElement.classList.add('anchored');
    const target = document.getElementById(decodeURIComponent(window.location.hash.slice(1)));
    if (!target) return;
    requestAnimationFrame(() => requestAnimationFrame(() => {
      const header = document.querySelector('.nav')?.getBoundingClientRect().height || 68;
      const top = target.getBoundingClientRect().top + window.scrollY - header - 18;
      window.scrollTo({ top: Math.max(0, top), behavior: 'auto' });
    }));
  };
  settleHash();
  window.addEventListener('hashchange', settleHash);
})();
