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
    const onScroll = () => nav.classList.toggle('scrolled', window.scrollY > 12);
    window.addEventListener('scroll', onScroll, { passive: true });
    onScroll();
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

  /* Reveal-on-scroll */
  const revealEls = Array.from(document.querySelectorAll('.reveal'));
  const inView = (el, factor) => el.getBoundingClientRect().top < window.innerHeight * (factor || 0.95);
  const sweep = () => {
    revealEls.forEach((el) => {
      if (!el.classList.contains('in') && inView(el, 0.95)) el.classList.add('in');
    });
    if (term && !played && inView(term, 0.85)) playTerm();
  };
  let sweepQueued = false;
  const queueSweep = () => {
    if (sweepQueued) return;
    sweepQueued = true;
    requestAnimationFrame(() => {
      sweepQueued = false;
      sweep();
    });
  };
  window.addEventListener('scroll', queueSweep, { passive: true });
  window.addEventListener('resize', queueSweep, { passive: true });
  sweep();
  window.addEventListener('load', queueSweep);
  setTimeout(sweep, 400);

  /* Copy buttons: one code path for every [data-copy] on the site. */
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
      setTimeout(() => {
        button.classList.remove('copied');
        button.textContent = original;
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
  if (tocLinks.length && 'IntersectionObserver' in window) {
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
})();
