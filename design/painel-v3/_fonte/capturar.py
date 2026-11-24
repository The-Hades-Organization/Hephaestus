"""uv run --with playwright python capturar.py 1 [2 3...]  -> conceito-N/capturas/*.png"""
import sys, os, pathlib
from playwright.sync_api import sync_playwright
base = pathlib.Path(__file__).resolve().parent.parent
ns = sys.argv[1:] or ['1','2','3','4','5']
with sync_playwright() as p:
    b = p.chromium.launch()
    for n in ns:
        out = base / f'conceito-{n}' / 'capturas'; out.mkdir(exist_ok=True)
        url = (base / f'conceito-{n}' / 'index.html').as_uri()
        for dev, vp in (('desk', (1440, 900)), ('cel', (390, 844))):
            for tema in ('claro', 'escuro'):
                ctx = b.new_context(viewport={'width': vp[0], 'height': vp[1]}, color_scheme='dark' if tema == 'escuro' else 'light')
                pg = ctx.new_page(); errs = []
                pg.on('console', lambda m: errs.append(m.text) if m.type == 'error' else None)
                pg.on('pageerror', lambda e: errs.append(str(e)))
                for tela in ('frota', 'app', 'hosts', 'incidente'):
                    pg.goto(f'{url}?tema={tema}#{tela}'); pg.reload(); pg.wait_for_timeout(250)
                    h = pg.evaluate('document.documentElement.scrollHeight')
                    pg.set_viewport_size({'width': vp[0], 'height': max(vp[1], h)}); pg.wait_for_timeout(100)
                    pg.screenshot(path=str(out / f'{tela}-{dev}-{tema}.png'))
                    pg.set_viewport_size({'width': vp[0], 'height': vp[1]})
                    ov = pg.evaluate('document.documentElement.scrollWidth - innerWidth')
                    if ov > 0: print(f'c{n} {tela} {dev} {tema}: overflow horizontal {ov}px')
                if errs: print('erros', n, errs[:3])
                ctx.close()
    b.close()
