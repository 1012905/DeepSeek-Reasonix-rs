import { defineConfig } from 'astro/config';
import sitemap from '@astrojs/sitemap';

// Custom-domain deployment: https://reasonix.qd.je/
// `base` is `/` because the domain carries no path prefix; every generated URL
// and asset path is therefore rooted at the host. The site is a static build;
// nothing is rendered on a server at request time.
export default defineConfig({
  site: 'https://reasonix.qd.je',
  base: '/',
  // Documentation code samples intentionally use source newlines as content.
  // Astro 7's JSX-style compression removes those newlines unless disabled.
  compressHTML: false,
  build: { assets: 'static' },
  integrations: [
    sitemap({
      // Chinese is served from the root; /en/ is the English mirror. The /zh/
      // pages are noindex redirect aliases for old links and must not appear in
      // the sitemap.
      filter: (page) => !/\/404\/?$/.test(page) && !/\/zh(\/|$)/.test(page),
    }),
  ],
});
