#!/usr/bin/env python3
"""Check tracked guide links, navigation and translation pairs. No network access."""
from html.parser import HTMLParser
from pathlib import Path
import argparse
import json
import posixpath
import re
import subprocess
import unicodedata
from urllib.parse import unquote, urlsplit

from markdown_it import MarkdownIt

ROOT = Path(__file__).resolve().parents[1]
ARCH = 'docs/architecture/'


def slug(text):
    return ''.join(c for c in text.lower().strip() if c in '_- ' or
                   unicodedata.category(c)[0] in ('L', 'M', 'N')).replace(' ', '-')


class Html(HTMLParser):
    def __init__(self, links, anchors):
        super().__init__()
        self.links, self.anchors = links, anchors

    def handle_starttag(self, tag, attrs):
        data = dict(attrs)
        if tag in ('a', 'img', 'source'):
            self.links.append(data.get('href') or data.get('src') or '')
        self.anchors.update(v for k, v in attrs if k in ('id', 'name') and v)


def scan(documents, paths):
    parser = MarkdownIt('commonmark', {'html': True})
    findings, diagrams, links, anchors = [], [], [], {}
    for name, body in documents.items():
        tokens = parser.parse(body)
        ids = anchors[name] = set()
        for i, token in enumerate(tokens):
            line = token.map[0] + 1 if token.map else 1
            references = []
            if token.type == 'heading_open':
                title = ''.join(c.content for c in tokens[i+1].children or [] if c.type in ('text', 'code_inline'))
                base = label = slug(title)
                n = 0
                while label in ids:
                    n += 1
                    label = f'{base}-{n}'
                ids.add(label)
            if token.type == 'fence' and token.info.strip() == 'mermaid':
                if not token.content.strip() or not body.splitlines()[token.map[1]-1].strip().startswith(token.markup):
                    findings.append(f'{name}:{line} empty or unterminated diagram')
                diagrams.append(dict(path=name, line=line, source=token.content))
            if token.type == 'html_block':
                Html(references, ids).feed(token.content)
            for child in token.children or []:
                if child.type in ('link_open', 'image'):
                    references.append(child.attrGet('href') or child.attrGet('src') or '')
                if child.type == 'html_inline':
                    Html(references, ids).feed(child.content)
            for href in references:
                if not href or href.startswith('/') or urlsplit(href).scheme:
                    continue
                url = urlsplit(href)
                target = posixpath.normpath(posixpath.join(posixpath.dirname(name), unquote(url.path))) if url.path else name
                links.append((name, line, target, unquote(url.fragment)))
    directories = {str(d) for name in paths for d in Path(name).parents}
    for name, line, target, anchor in links:
        if target not in paths and target not in directories:
            findings.append(f'{name}:{line} missing {target}')
        elif anchor and target in anchors and not {anchor, anchor.lower()} & anchors[target]:
            findings.append(f'{name}:{line} unknown anchor {target}#{anchor}')
    for name in documents:
        if (name.startswith('docs/') and name.endswith('.zh-CN.md') and name[:-9]+'.md' not in documents
                and not re.search(r'_\d{8}\.zh-CN\.md$', name)):
            findings.append(f'{name} missing English edition')
    stems = sorted({name.removesuffix('.md').removesuffix('.zh-CN') for name in documents
                    if re.fullmatch(ARCH+r'\d\d-.*\.md', name)})
    for ext in ('.md', '.zh-CN.md'):
        for i, stem in enumerate(stems):
            name = stem + ext
            if name not in documents:
                findings.append(f'missing translation {name}')
                continue
            incoming = {src for src, _, dst, _ in links if dst == name}
            for index in (ARCH+'README.md', 'README'+ext):
                if index not in incoming:
                    findings.append(f'{index} missing chapter {name}')
            nav = documents[name].split('<!-- ai-learning-navigation:start -->')[-1].split('<!-- ai-learning-navigation:end -->')[0]
            for j in [i-1, i+1]:
                if 0 <= j < len(stems) and '('+Path(stems[j]).name+ext+')' not in nav:
                    findings.append(f'{name} missing adjacent chapter {stems[j]}')
    return findings, diagrams, len(links)


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--diagrams', type=Path)
    ap.add_argument('--base', help='git base revision for review reminders')
    args = ap.parse_args()
    paths = set(subprocess.check_output(['git','ls-files','-z'], cwd=ROOT).decode().split('\0')) - {''}
    documents = {f: (ROOT/f).read_text() for f in sorted(paths)
                 if f.lower().endswith('.md') and not f.startswith('patches/')}
    errors, diagrams, count = scan(documents, paths)
    if args.diagrams:
        args.diagrams.write_text(json.dumps(diagrams, ensure_ascii=False))
    if args.base:
        changed = set(subprocess.check_output(['git','diff','--name-only',args.base,'HEAD'],cwd=ROOT,text=True).splitlines())
        for source, guide in [('crates/clawd/src/agent_engine/', ARCH+'01-agent-loop.md'),
                              ('crates/clawd/src/memory/', ARCH+'17-rag-knowledge-retrieval.md'),
                              ('crates/skills/kb/', ARCH+'17-rag-knowledge-retrieval.md'),
                              ('crates/clawd/src/repo/channel_delivery', ARCH+'11-task-artifact-delivery.md'),
                              ('UI/src/', 'UI/README.md')]:
            if any(f.startswith(source) for f in changed) and guide not in changed:
                print('Review guide for changes in', source, guide)
    for issue in errors:
        print(issue)
    print(f'DOCUMENTATION files={len(documents)} links={count} diagrams={len(diagrams)} findings={len(errors)}')
    return int(bool(errors))


if __name__ == '__main__':
    raise SystemExit(main())
