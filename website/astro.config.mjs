import starlight from '@astrojs/starlight';
import { defineConfig } from 'astro/config';

const repo = 'https://github.com/jonocairns/ripcord-rs';

export default defineConfig({
  site: 'https://ripcord.here',
  integrations: [
    starlight({
      title: 'Ripcord Docs',
      favicon: '/favicon.svg',
      head: ['regular', 'bold', 'black'].map(weight => ({
        tag: 'link',
        attrs: { rel: 'preload', href: `/fonts/figtree-${weight}.woff2`, as: 'font', type: 'font/woff2', crossorigin: 'anonymous' },
      })),
      social: [{ icon: 'github', label: 'GitHub', href: repo }],
      markdown: { processedDirs: ['../docs'] },
      expressiveCode: {
        themes: ['starlight-dark'],
        defaultProps: { wrap: true },
        styleOverrides: {
          borderRadius: '0.65rem',
          codeBackground: '#191935',
          frames: {
            frameBoxShadowCssValue: 'none',
            terminalBackground: '#191935',
            terminalTitlebarBackground: '#272640',
          },
        },
      },
      components: {
        SiteTitle: './src/components/SiteTitle.astro',
        PageTitle: './src/components/PageTitle.astro',
      },
      customCss: ['./src/styles/docs.css'],
      sidebar: [
        { label: 'Getting started', items: ['docs/join', { slug: 'download', label: 'Install on Windows' }] },
        { label: 'Self-hosting', items: ['docs/host', 'docs/access', 'docs/recovery'] },
        { label: 'Reference', items: ['docs/network', 'docs/backups', 'docs/upgrades', 'docs/notifications'] },
        'privacy',
        { label: 'Release notes ↗', link: `${repo}/releases` },
        { label: 'Report a security issue ↗', link: `${repo}/security/advisories/new` },
      ],
    }),
  ],
});
