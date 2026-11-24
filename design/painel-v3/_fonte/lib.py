"""Dados de exemplo e peças comuns dos mocks. Tudo é exemplo (marcado na tela), nada vem de produção."""
import random, html
esc = html.escape

def series(seed, n, lo, hi, spike=None, flat_after=None):
    r = random.Random(seed); v = (lo + hi) / 2; out = []
    for i in range(n):
        v += r.uniform(-1, 1) * (hi - lo) * .12; v = min(hi, max(lo, v))
        if spike and i in spike: v = hi * spike[i]
        out.append(v)
    if flat_after is not None:
        for i in range(flat_after, n): out[i] = 0
    return out

def spark(vals, w=120, h=28, limit=None, top=None, cls=''):
    top = top or max(max(vals), limit or 0) or 1
    pts = [(i * w / (len(vals) - 1), h - 2 - (v / top) * (h - 4)) for i, v in enumerate(vals)]
    d = ' '.join(f'{x:.1f},{y:.1f}' for x, y in pts)
    s = f'<svg class="sp {cls}" viewBox="0 0 {w} {h}" width="{w}" height="{h}" role="img" aria-label="série de 24 horas" preserveAspectRatio="none">'
    s += f'<polygon class="sk-area" points="0,{h} {d} {w},{h}"/>'
    if limit: ly = h - 2 - limit / top * (h - 4); s += f'<line class="sk-lim" x1="0" x2="{w}" y1="{ly:.1f}" y2="{ly:.1f}"/>'
    return s + f'<polyline class="sk-line" points="{d}"/></svg>'

def health(marks, w=120, h=14):
    """marks: string de 24 chars: o = ok, f = falha, n = sem dado"""
    bw = w / len(marks)
    r = ''.join(f'<rect class="{c if c!="o" else ""}" x="{i*bw+.5:.1f}" y="0" width="{bw-1:.1f}" height="{h}" rx="1"/>' for i, c in enumerate(marks))
    return f'<svg class="sp hs" viewBox="0 0 {w} {h}" width="{w}" height="{h}" role="img" aria-label="health nas últimas 24 horas">{r}</svg>'

def pill(kind, text):
    return f'<span class="pill {kind if kind!="ok" else ""}"><i></i>{text}</span>'

# estados: ok, err, wait, off, warn
APPS = [
 dict(n='cutebook', st='err', stl='Falhou', rel='v0.9.3', relw='deploy hoje 13:58', mem=0, lim=256, cpu=0, dom='cutebook.example.com', inst='0/1',
      mark='o'*23+'f', since='caiu às 14:02', exit='101 (panic)', restarts=4, port=3120,
      db='cutebook', dbsz='312 MB', bk='hoje 03:00', alert='Saiu com código 101 quatro vezes desde 14:02: pool do Postgres recusou conexão.',
      avail='95,8%', ev='Falhou às 14:02', seed=1),
 dict(n='relay', st='wait', stl='Reiniciando', rel='v1.2.0', relw='deploy há 2 min', mem=38, lim=128, cpu=4, dom='relay.example.com', inst='1/2',
      mark='o'*23+'n', since='reiniciando há 20 s', exit='0', restarts=0, port=3210, db='—', dbsz='', bk='', alert='Azul/verde: instância 2 aguarda a saúde antes de entrar no balanceador.',
      avail='99,9%', ev='Deploy v1.2.0, há 2 min', seed=2),
 dict(n='assessor', st='warn', stl='Ativa', rel='v2.4.1', relw='deploy há 3 d', mem=212, lim=256, cpu=18, dom='assessor.example.com', inst='1/1',
      mark='o'*24, since='no ar há 3 d 4 h', exit='—', restarts=1, port=8081, db='assessor', dbsz='88 MB', bk='hoje 03:00',
      alert='Memória em 83% do limite (212 de 256 MB).', avail='100%', ev='Memória acima de 80%, ontem 22:10', seed=3),
 dict(n='notebook', st='ok', stl='Ativa', rel='v0.14.2', relw='deploy há 6 d', mem=96, lim=256, cpu=7, dom='notebook.example.com', inst='2/2',
      mark='o'*24, since='no ar há 6 d 2 h', exit='—', restarts=0, port=3099, db='notebook', dbsz='1,4 GB', bk='hoje 03:00', alert='',
      avail='100%', ev='Backup concluído, 03:00', seed=4),
 dict(n='ledger', st='off', stl='Parada', rel='v0.3.0', relw='parada pelo dono, ontem', mem=0, lim=64, cpu=0, dom='—', inst='0/1',
      mark='n'*24, since='parada desde ontem 19:40', exit='0', restarts=0, port=3300, db='—', dbsz='', bk='', alert='', avail='—', ev='Parada por panel:alice', seed=5),
]
for a in APPS:
    a['mem_s'] = series(a['seed'], 30, a['lim'] * .25, max(a['mem'], a['lim'] * .3), flat_after=(26 if a['n'] == 'cutebook' else None))
    if a['st'] == 'off': a['mem_s'] = [0] * 30
    a['cpu_s'] = series(a['seed'] + 10, 30, 2, max(a['cpu'], 6) * 2.2, flat_after=(26 if a['n'] == 'cutebook' else None))
APP = {a['n']: a for a in APPS}

HOSTS = [
 dict(n='vps-b', sub='Oracle E2.1.Micro · x86_64', ram=('612 MB', '1 GB', 61), disco=('9,8 GB', '47 GB', 21), cpu='11%', carga='0,24', up='41 d', ver='hephaestus 0.18.0', caddy='ok', pg='ok', daemon='28 MB de 64 MB', lat='—', apps=5, run=3, here=True),
 dict(n='tupa', sub='VPS de exemplo · aarch64', ram=('301 MB', '2 GB', 15), disco=('4,1 GB', '40 GB', 10), cpu='3%', carga='0,05', up='12 d', ver='hephaestus 0.18.0', caddy='ok', pg='off', daemon='22 MB de 64 MB', lat='38 ms', apps=2, run=2, here=False),
]

EVENTS = [  # (hora, tom, texto)
 ('14:06', 'err', 'cutebook: 4º reinício automático, saída 101'),
 ('14:02', 'err', 'cutebook falhou: pool do Postgres recusou conexão'),
 ('13:58', 'ok', 'deploy cutebook v0.9.3 (azul/verde caiu para reinício: sem URL de saúde)'),
 ('13:41', 'ok', 'relay: deploy v1.2.0 iniciado por mcp:agente-ci'),
 ('11:20', 'ok', 'env de assessor alterado: 2 chaves (valores não aparecem)'),
 ('03:00', 'ok', 'backup de notebook, assessor e cutebook concluído'),
]
AUDIT = [
 (4821, '14:02', 'systemd', 'app.state_changed', 'cutebook → failed', 'sistema'),
 (4820, '13:58', 'panel:alice', 'app.deploy', 'cutebook v0.9.2 → v0.9.3', 'painel'),
 (4819, '13:41', 'mcp:agente-ci', 'app.deploy', 'relay v1.1.4 → v1.2.0', 'MCP'),
 (4818, '11:20', 'cli:alice', 'app.env.set', 'assessor: DATABASE_POOL, RUST_LOG', 'CLI'),
 (4817, '03:00', 'system', 'db.backup', 'notebook, assessor, cutebook', 'sistema'),
]
ENV = [('DATABASE_URL', 'cutebook (postgres local)', 'valor oculto'), ('DATABASE_POOL', '4', 'alterado hoje 11:20'), ('RUST_LOG', 'info', ''), ('PORT', '3120', 'gerenciado')]
RELEASES = [('v0.9.3', 'atual · deploy 13:58 por panel:alice', 'cur'), ('v0.9.2', 'ontem 18:12 · 14 MB', ''), ('v0.9.1', '20/11 · 14 MB', '')]
HEADERS = [('cutebook.example.com', 'Strict-Transport-Security: max-age=31536000'), ('cutebook.example.com', 'remove: Server')]

ICO = dict(
 frota='<svg class="ico" viewBox="0 0 22 22" aria-hidden="true"><rect x="3" y="3" width="7" height="7" rx="3.5"/><rect x="12" y="3" width="7" height="7" rx="3.5"/><rect x="3" y="12" width="7" height="7" rx="3.5"/><rect x="12" y="12" width="7" height="7" rx="3.5"/></svg>',
 hosts='<svg class="ico" viewBox="0 0 22 22" aria-hidden="true"><rect x="2" y="3" width="8" height="6" rx="1.5"/><rect x="12" y="13" width="8" height="6" rx="1.5"/><path d="M10 6h4v7M6 9v4h6"/></svg>',
 bancos='<svg class="ico" viewBox="0 0 22 22" aria-hidden="true"><ellipse cx="11" cy="5.5" rx="7" ry="2.5"/><path d="M4 5.5v11c0 1.4 3.1 2.5 7 2.5s7-1.1 7-2.5v-11M4 11c0 1.4 3.1 2.5 7 2.5s7-1.1 7-2.5"/></svg>',
 auditoria='<svg class="ico" viewBox="0 0 22 22" aria-hidden="true"><path d="M6 3h10v16H6zM9 8h4M9 11h4M9 14h2"/></svg>',
 acessos='<svg class="ico" viewBox="0 0 22 22" aria-hidden="true"><circle cx="8" cy="11" r="3.5"/><path d="M11.5 11H19M16 11v3M19 11v2"/></svg>',
 sistema='<svg class="ico" viewBox="0 0 22 22" aria-hidden="true"><rect x="3" y="4" width="16" height="6" rx="1.5"/><rect x="3" y="12" width="16" height="6" rx="1.5"/><path d="M6.5 7h.01M6.5 15h.01"/></svg>')
MARCA = '<svg viewBox="0 0 32 32" aria-hidden="true"><path d="M5 3v26M27 3v26" fill="none" stroke="currentColor" stroke-linejoin="round" stroke-linecap="round" stroke-width="4"/><path class="ac" d="M5 16h5v-5h7v10h5v-5h5" fill="none" stroke-width="3" stroke-linejoin="miter"/></svg>'

def header(nav_labels=None):
    nav = ''
    for k, lab in [('frota', 'Frota'), ('hosts', 'Hosts'), ('bancos', 'Bancos'), ('auditoria', 'Auditoria'), ('acessos', 'Acessos'), ('sistema', 'Sistema')]:
        lab = (nav_labels or {}).get(k, lab)
        if k in ('frota', 'hosts'):
            nav += f'<a href="#{k}" data-nav="{k}">{ICO[k]}{lab}</a>'
        else:
            nav += f'<a href="#" data-nav="{k}" aria-disabled="true" title="Fora do escopo deste mock" onclick="return false">{ICO[k]}{lab}</a>'
    return (f'<header class="cab"><a class="marca" href="#frota">{MARCA}Hephaestus</a><nav aria-label="Principal">{nav}</nav>'
            '<div class="host"><select class="hostsel" aria-label="Host"><option>Este host (vps-b)</option><option>tupa</option></select>'
            '<span class="d mut" style="color:inherit;opacity:.8">alice · admin</span><button id="tema" class="tema" type="button" aria-pressed="false">Escuro</button></div></header>'
            '<p class="ex">dados de exemplo · mock estático</p>')

def page(n, title, css, body, nav_labels=None):
    return f'''<!doctype html>
<html lang="pt-BR" data-tema="claro"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>{esc(title)} · Hephaestus v3</title>
<script>try{{var t=localStorage.getItem('hephaestus-v3-tema')||(matchMedia('(prefers-color-scheme: dark)').matches?'escuro':'claro');document.documentElement.setAttribute('data-tema',t)}}catch(e){{}}</script>
<link rel="stylesheet" href="../base.css"><style>{css}</style></head><body>
{header(nav_labels)}
{body}
<script src="../mock.js"></script></body></html>'''

LOG = [('14:02:11','err','thread \'main\' panicked at db.rs:88: pool timed out'),('14:02:11','err','cutebook.service: Main process exited, code=exited, status=101'),
 ('14:02:16','','cutebook.service: Scheduled restart job, restart counter is at 1'),('14:02:17','','INFO cutebook v0.9.3 listening on 127.0.0.1:3120'),
 ('14:02:19','err','ERROR sqlx: error connecting: password authentication failed for user "cutebook"'),('14:06:40','err','cutebook.service: Failed with result \'exit-code\'; restart counter is at 4')]
def logbox(n=6):
    rows=''.join(f'<div class="{k}"><span>{t}</span> {esc(x)}</div>' for t,k,x in LOG[:n])
    return f'<div class="logbox mono" role="log" aria-label="Últimas linhas do journal de cutebook">{rows}</div>'
LOGCSS=".logbox{background:var(--ink);color:var(--bg);border-radius:6px;padding:12px 14px;font-size:12.5px;line-height:1.6;overflow:auto;white-space:nowrap}.logbox span{opacity:.6}.logbox .err{color:#FF9C92}:root[data-tema=escuro] .logbox{background:#0A0706;color:#F5ECE3;box-shadow:inset 0 0 0 1px var(--line)}"
