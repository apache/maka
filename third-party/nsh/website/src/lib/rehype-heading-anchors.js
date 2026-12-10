import { visit } from 'unist-util-visit';

const LINK_LABEL = { en: 'Link to this section', 'zh-CN': '本节链接' };

// Every heading already carries an id, which is what makes a deep link work.
// This adds the affordance: a link the reader can click to put that address in
// the URL bar, sitting in the margin so it never shifts the heading text.
export function rehypeHeadingAnchors() {
  return (tree, file) => {
    const path = file?.path ?? file?.history?.[0] ?? '';
    const ariaLabel = /(?:^|[\\/])zh-CN[\\/]/.test(path) ? LINK_LABEL['zh-CN'] : LINK_LABEL.en;

    visit(tree, 'element', (node) => {
      if (!/^h[2-4]$/.test(node.tagName)) return;
      const id = node.properties?.id;
      if (!id) return;

      node.children.unshift({
        type: 'element',
        tagName: 'a',
        properties: {
          className: ['heading-anchor'],
          href: `#${id}`,
          ariaLabel,
        },
        children: [{ type: 'text', value: '#' }],
      });
    });
  };
}
