import { defineConfig } from 'astro/config';
import sitemap from '@astrojs/sitemap';

// Project Pages deployment: https://1012905.github.io/DeepSeek-Reasonix-rs/
// `base` is required so that every generated URL and asset path carries the
// repository prefix. The site is a static build; nothing is rendered on a
// server at request time.
export default defineConfig({
  site: 'https://1012905.github.io',
  base: '/DeepSeek-Reasonix-rs',
  // Documentation code samples intentionally use source newlines as content.
  // Astro 7's JSX-style compression removes those newlines unless disabled.
  compressHTML: false,
  build: { assets: 'static' },
  integrations: [
    sitemap({
      // Only pages that exist in this repository are listed. The account,
      // community and remote surfaces of the upstream site are not part of
      // this deployment.
      filter: (page) => !/\/404\/?$/.test(page),
    }),
  ],
});
