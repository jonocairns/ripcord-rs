import { readFile } from 'node:fs/promises';
import { defineCollection } from 'astro:content';
import { docsLoader } from '@astrojs/starlight/loaders';
import { docsSchema } from '@astrojs/starlight/schema';

export const collections = {
  docs: defineCollection({
    schema: docsSchema(),
    loader: {
      name: 'ripcord-guides',
      async load(context) {
        await docsLoader().load(context);
        // Publish the same Markdown that the README links to. Page boundaries
        // are invisible on GitHub, where each guide reads as a single document.
        for (const file of ['self-hosting.md', 'windows-updates.md']) {
          const fileURL = new URL(`../docs/${file}`, context.config.root);
          const source = await readFile(fileURL, 'utf8');
          const pages = [];
          const anchors = new Map<string, string>();
          for (const section of source.trim().split(/^<!-- page: /m)) {
            if (!section) continue;
            const match = /^([\w/-]+) -->\s*# (.+)\r?\n/.exec(section);
            if (!match) throw new Error(`Expected a page marker and title in ${file}`);
            const [header, id, title] = match;
            const body = section.slice(header.length).replaceAll('](https://ripcord.here/', '](/');
            const data = await context.parseData({ id, data: { title } });
            const rendered = await context.renderMarkdown(body, { fileURL });
            for (const { slug } of rendered.metadata?.headings ?? []) anchors.set(slug, id);
            pages.push({ id, data, body, rendered });
          }
          for (const page of pages) {
            // Keep same-document links working when their targets move to another page.
            page.rendered.html = page.rendered.html.replace(/href="#([\w-]+)"/g, (link, slug) => {
              const target = anchors.get(slug);
              return target && target !== page.id ? `href="/${target}/#${slug}"` : link;
            });
            context.store.set(page);
          }
        }
      },
    },
  }),
};
