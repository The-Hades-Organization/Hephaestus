from lib import *
import random

# ---------- tempo ----------
# Minutos desde ontem 00:00. "Agora" é hoje 14:10.
def T(hhmm, dia=1):
    h, m = map(int, hhmm.split(':')); return dia * 1440 + h * 60 + m
NOW = T('14:10')
JANELAS = {'24': (NOW - 1440, 1440, 240), '6': (NOW - 360, 360, 60), 'inc': (T('13:55'), 15, 1)}  # início, duração, passo da grade
PX = {'dsk': 900, 'mob': 340}  # largura suposta da régua, só para decidir agrupamento e rótulos
def X(t, w): s, l, _ = JANELAS[w]; return (t - s) / l * 100
def hhmm(t): t %= 1440; return f'{t // 60:02d}:{t % 60:02d}'

# ---------- eventos (texto para o dono; jargão só no detalhe) ----------
# (id, instante, tipo, rótulo curto, frase, detalhe técnico, quem, apps, host)
EV = [
 (4823, T('14:08'), 'deploy', 'deploy v1.2.0', 'relay: a v1.2.0 foi publicada e a app está reiniciando.', 'troca azul/verde: a instância 2 aguarda a verificação de saúde', 'mcp:agente-ci', ['relay'], 'vps-b'),
 (4822, T('14:06'), 'reinicio', '4º reinício', 'cutebook reiniciou sozinha pela 4ª vez e caiu de novo.', 'saída 101 (panic) · contador de reinício do systemd: 4', 'systemd', ['cutebook'], 'vps-b'),
 (4821, T('14:02'), 'falha', 'falhou', 'cutebook parou de responder: não consegue falar com o banco.', 'pool do Postgres recusou conexão · saída 101', 'systemd', ['cutebook'], 'vps-b'),
 (4820, T('13:58'), 'deploy', 'deploy v0.9.3', 'Você publicou a v0.9.3 do cutebook. A troca sem queda não foi possível e a app foi reiniciada.', 'azul/verde → reinício: sem URL de saúde', 'panel:alice', ['cutebook'], 'vps-b'),
 (4818, T('11:20'), 'env', 'ambiente alterado', 'assessor: 2 variáveis de ambiente mudaram (os valores não aparecem).', 'DATABASE_POOL, RUST_LOG', 'cli:alice', ['assessor'], 'vps-b'),
 (4817, T('03:00'), 'backup', 'backup', 'Backup diário feito: notebook, assessor e cutebook.', 'db.backup · 3 bancos', 'sistema', ['notebook', 'assessor', 'cutebook'], 'vps-b'),
 (4813, T('03:00'), 'backup', 'backup', 'Backup diário feito em tupa.', 'db.backup · 1 banco', 'sistema', ['pixel'], 'tupa'),
 (4816, T('22:10', 0), 'alerta', 'memória > 80%', 'assessor passou de 80% da memória permitida (205 de 256 MB).', 'limite do cgroup: 256 MB', 'sistema', ['assessor'], 'vps-b'),
 (4815, T('19:40', 0), 'parada', 'parada', 'ledger foi parada por você.', 'app.stop', 'panel:alice', ['ledger'], 'vps-b'),
 (4814, T('18:12', 0), 'deploy', 'deploy v0.9.2', 'Você publicou a v0.9.2 do cutebook.', 'app.deploy v0.9.1 → v0.9.2', 'panel:alice', ['cutebook'], 'vps-b'),
 (4812, T('16:40', 0), 'deploy', 'deploy v0.4.0', 'pixel: a v0.4.0 foi publicada.', 'app.deploy v0.3.9 → v0.4.0', 'cli:alice', ['pixel'], 'tupa'),
]
EVD = [dict(id=i, t=t, k=k, s=s, tx=tx, dt=dt, q=q, apps=ap, host=h) for i, t, k, s, tx, dt, q, ap, h in EV]
GRUPO = dict(falha='estado', reinicio='estado', parada='estado', alerta='estado', deploy='deploy', env='env', backup='banco')
TOM = dict(falha='err', reinicio='err', alerta='warn', parada='', deploy='', env='', backup='')
GRAVE = ['falha', 'reinicio', 'alerta', 'parada', 'deploy', 'env', 'backup']
def ic(k, cls=''): return f'<svg class="ic {TOM[k]} {cls}" viewBox="0 0 16 16" aria-hidden="true"><use href="#k-{k}"/></svg>'
SPRITE = '''<svg width="0" height="0" style="position:absolute" aria-hidden="true"><defs>
<symbol id="k-deploy" viewBox="0 0 16 16"><path d="M8 2 14.5 13.5h-13z" fill="currentColor"/></symbol>
<symbol id="k-backup" viewBox="0 0 16 16"><circle cx="8" cy="8" r="5" fill="none" stroke="currentColor" stroke-width="2.4"/></symbol>
<symbol id="k-env" viewBox="0 0 16 16"><rect x="3" y="3" width="10" height="10" rx="1.5" fill="none" stroke="currentColor" stroke-width="2.4"/><path d="M6 8h4" stroke="currentColor" stroke-width="2"/></symbol>
<symbol id="k-parada" viewBox="0 0 16 16"><rect x="3" y="3" width="10" height="10" rx="1.5" fill="currentColor"/></symbol>
<symbol id="k-alerta" viewBox="0 0 16 16"><path d="M5 2h6l4 6-4 6H5L1 8z" fill="currentColor"/></symbol>
<symbol id="k-falha" viewBox="0 0 16 16"><path d="M8 1 15 8 8 15 1 8z" fill="currentColor"/></symbol>
<symbol id="k-reinicio" viewBox="0 0 16 16"><path d="M8 2.2 13.8 8 8 13.8 2.2 8z" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linejoin="round"/></symbol>
</defs></svg>'''

def dia(t): return 'hoje' if t >= 1440 else 'ontem'
def quando(t): return hhmm(t) if t >= 1440 + 0 and t >= NOW - 1440 + 0 and dia(t) == 'hoje' else f'ontem {hhmm(t)}'
def tip_item(e):
    num = f' · #{e["id"]}' if e.get('id') else ''
    return f'<p><b>{quando(e["t"])}</b> {esc(e["tx"])}<small class="mono">{esc(e["dt"])} · {esc(e["q"])}{num}</small></p>'

def etiqueta(clu):
    if len(clu) > 1: return f'{len(clu)} eventos'
    return clu[0]['s']

def markers(evs, w, px, row_cls=''):
    """Marcadores da faixa de eventos: agrupa o que cai a menos de 30 px, decide onde cabe o rótulo."""
    pts = sorted([(X(e['t'], w), e) for e in evs if 0 <= X(e['t'], w) <= 100], key=lambda p: p[0])
    grupos = []
    for x, e in pts:
        if grupos and (x - grupos[-1][-1][0]) * px / 100 < 22: grupos[-1].append((x, e))
        else: grupos.append([(x, e)])
    xs = [sum(p[0] for p in g) / len(g) for g in grupos]
    out = ''; ocupado = -99
    for i, g in enumerate(grupos):
        x = xs[i]; xp = x * px / 100; clu = [e for _, e in g]
        rot = etiqueta(clu); lw = len(rot) * 6.4 + 8
        prox = xs[i + 1] * px / 100 - 14 if i + 1 < len(grupos) else px + 99
        lado = ''
        if xp + 14 + lw <= min(prox, px + 4): lado = 'r'
        elif xp - 14 - lw >= max(ocupado, 0): lado = 'l'
        if lado == 'r': ocupado = xp + 14 + lw
        else: ocupado = xp + 14
        k = min((e['k'] for e in clu), key=GRAVE.index)
        badge = f'<b class="n">{len(clu)}</b>' if len(clu) > 1 else ''
        lb = f'<span class="lb">{esc(rot)}</span>' if lado else ''
        cls = 'l' if lado == 'l' else ''
        tr = 'tr' if x > 55 else ''
        aria = f'{rot}: ' + '; '.join(f'{quando(e["t"])} {e["tx"]}' for e in clu)
        tip = ''.join(tip_item(e) for e in sorted(clu, key=lambda e: e['t']))
        if len(clu) > 1 and not lado == 'l': x = min(x, 100 - 34 / px * 100)
        out += (f'<div class="mk {cls} {tr}" style="--x:{x:.2f}%"><button type="button" class="mb" aria-expanded="false" aria-label="{esc(aria)}">'
                f'{ic(k)}{badge}{lb}</button><div class="tip" role="tooltip">{tip}</div></div>')
    return out

# ---------- eixo e grade ----------
def ticks(w, px):
    s, l, passo = JANELAS[w]
    if w == 'inc' and px < 600: passo = 5
    t = (s // passo + 1) * passo; out = []
    while t < s + l:
        x = X(t, w)
        if w == 'inc' or (100 - x) * px / 100 >= 110: out.append((t, x))
        t += passo
    return out
def eixo(w, px, rotulo=''):
    sp = ''
    for t, x in ticks(w, px):
        d = ' <em>hoje</em>' if t == 1440 and w != 'inc' else ''
        sp += f'<i class="t" style="left:{x:.2f}%"></i><span style="left:{x:.2f}%">{hhmm(t)}{d}</span>'
    return f'<div class="eixo"><span class="rot">{rotulo}</span><div class="reg">{sp}<b class="ag">agora {hhmm(NOW)}</b></div><span></span></div>'
def grade(w, px):
    return ''.join(f'<i class="g{" d" if t == 1440 and w != "inc" else ""}" style="left:{x:.2f}%"></i>' for t, x in ticks(w, px))

def V(fn, wins=('24', '6')):
    """Uma cópia por janela e por largura; o CSS mostra só a que vale."""
    o = ''
    for w in wins:
        for dev in ('dsk', 'mob'):
            o += f'<div class="v j{w} {dev}">{fn(w, PX[dev])}</div>'
    return o

# ---------- faixas de estado ----------
def seg(a, b, w, cls):
    l = max(0, X(a, w)); r = 100 if b is None else min(100, X(b, w))
    if r <= 0 or l >= 100: return ''
    if b is None: return f'<i class="bar {cls}" style="left:{l:.2f}%;right:0"></i>'
    return f'<i class="bar {cls}" style="left:{l:.2f}%;width:{r - l:.2f}%"></i>'
ESTADO = {
 'cutebook': [(0, T('14:02'), 'on'), (T('14:02'), None, 'err')],
 'relay': [(0, T('14:08'), 'on'), (T('14:08'), None, 'wait')],
 'assessor': [(0, None, 'on'), (T('22:10', 0), None, 'att')],
 'notebook': [(0, None, 'on')],
 'ledger': [(0, T('19:40', 0), 'on'), (T('19:40', 0), None, 'off')],
}
def na_app(n): return [e for e in EVD if n in e['apps']]
SUB = {'cutebook': 'v0.9.3 · caiu às 14:02', 'relay': 'v1.2.0 · reiniciando há 20 s', 'assessor': 'v2.4.1 · no ar há 3 d 4 h',
       'notebook': 'v0.14.2 · no ar há 6 d 2 h', 'ledger': 'v0.3.0 · parada desde ontem 19:40'}
def lane_estado(a, w, px, nome=True, rot=None):
    bars = ''.join(seg(s, e, w, c) for s, e, c in ESTADO[a['n']])
    esq = (f'<a class="nm" href="#app">{a["n"]}<small>{SUB[a["n"]]}</small></a>' if nome else f'<span class="nm"><span>{rot}</span><small>{SUB[a["n"]]}</small></span>')
    err = ' is-err' if a['st'] == 'err' else ''
    return (f'<div class="lane{err}">{esq}<div class="trk">{grade(w, px)}{bars}{markers(na_app(a["n"]), w, px)}<i class="ag"></i></div>'
            f'<div class="rt">{pill(a["st"], a["stl"])}</div></div>')

# ---------- curvas ----------
def serie_mem(n, base, pico_ate, pico, caiu):
    r = random.Random(n + int(base)); out = []
    for i in range(n):
        ramp = 0 if i < n - pico_ate else (i - (n - pico_ate)) / pico_ate
        out.append(base + r.uniform(-.06, .06) * base + ramp * (pico - base))
    if caiu: out[-1] = 0
    return out
MEM_CUTE = serie_mem(144, 70, 22, 188, True)
random.seed(3); CPU_CUTE = [max(0, 5 + random.uniform(-2, 3) + (i > 120) * (i - 120) * .35) for i in range(144)]; CPU_CUTE[-1] = 0
def fatia(v, w): return v[-36:] if w == '6' else v
def lane_curva(rot, sub, valor, vals, w, px, eventos=(), limite=None, top=None, h=64, vl=()):
    g = grade(w, px); lin = ''.join(f'<i class="vl {c}" style="left:{X(t, w):.2f}%"></i>' for t, c in vl if 0 <= X(t, w) <= 100)
    s = spark(fatia(vals, w) if w in ('24', '6') else vals, 900, h, limite, top)
    return (f'<div class="lane met"><span class="nm"><span>{rot}</span><small>{sub}</small></span><div class="trk" style="height:{h + 8}px">{g}{lin}{s}<i class="ag"></i></div>'
            f'<div class="rt val">{valor}</div></div>')

LEG = ('<div class="leg"><div><b>Estado</b><span><i class="sw on"></i>no ar</span><span><i class="sw wait"></i>reiniciando</span><span><i class="sw err"></i>fora do ar</span>'
       '<span><i class="sw off"></i>parada</span><span><i class="sw att"></i>memória acima de 80%</span></div>'
       '<div><b>Eventos</b>' + ''.join(f'<span>{ic(k)}{n}</span>' for k, n in [('deploy', 'deploy'), ('backup', 'backup'), ('env', 'ambiente alterado'), ('parada', 'parada'), ('alerta', 'alerta de memória'), ('falha', 'falha'), ('reinicio', 'reinício automático')]) + '</div></div>')

JAN = lambda: ('<div class="janela" role="group" aria-label="Janela de tempo"><button data-jan="6" aria-pressed="false">6 h</button><button data-jan="24" aria-pressed="true">24 h</button></div>')

CSS = LOGCSS + """
:root{--c1:168px;--c3:132px;--gap:28px;--ok-soft:color-mix(in srgb,var(--ok) 68%,var(--bg));--err-soft:color-mix(in srgb,var(--err) 9%,var(--bg))}
:root[data-tema=escuro]{--err-soft:color-mix(in srgb,var(--err) 14%,var(--bg))}
main{width:100%;max-width:1320px;margin:0 auto;padding:24px 40px 56px;overflow-x:clip}main *{min-width:0}
h1{font-family:var(--titulo);font-weight:400;font-size:34px;line-height:1.1}
.mut{color:var(--muted)}
.cab-t{display:flex;justify-content:space-between;align-items:end;gap:20px;flex-wrap:wrap;margin-bottom:18px}
.cab-t .lead{font-size:17px;margin-top:6px}.cab-t .lead b{color:var(--err)}
.janela{display:flex;border:2px solid var(--ink);border-radius:999px;overflow:hidden}.janela button{background:none;border:0;padding:0 18px;min-height:44px;font-family:var(--mono);font-size:13px}.janela [aria-pressed=true]{background:var(--ink);color:var(--bg)}
/* variantes por janela e largura: o servidor entrega uma só; o mock traz todas */
.v{display:contents}.v.mob{display:none}
[data-jan="6"] .v.j24,[data-jan="24"] .v.j6{display:none}
@media(max-width:720px){.v.dsk{display:none}.v.mob{display:contents}[data-jan="6"] .v.j24.mob,[data-jan="24"] .v.j6.mob{display:none}}
/* três colunas fixas: nome, régua, estado */
.eixo,.lane{display:grid;grid-template-columns:var(--c1) minmax(0,1fr) var(--c3);column-gap:var(--gap);align-items:center}
.eixo .reg{position:relative;height:34px;border-bottom:1px solid var(--ink);font-family:var(--mono);font-size:12px;color:var(--muted)}
.eixo .reg span:first-of-type{}
.eixo .reg span{position:absolute;top:2px;transform:translateX(-50%);white-space:nowrap}.eixo .reg em{font-style:normal;font-family:var(--corpo);font-weight:700;color:var(--ink)}
.eixo .reg .t{position:absolute;bottom:0;height:7px;border-left:1px solid var(--ink)}
.eixo .reg .ag{position:absolute;right:0;top:2px;transform:translateX(0);color:var(--brand-ink);font-weight:700;background:var(--bg);padding-left:6px}
.lane{border-bottom:1px solid var(--line)}
.lane.is-err{background:var(--err-soft);box-shadow:-12px 0 0 var(--err-soft),12px 0 0 var(--err-soft)}
.lane .nm{display:flex;flex-direction:column;line-height:1.25;text-decoration:none;font-weight:700;font-size:17px}.lane .nm small{font-weight:400;font-size:12.5px;color:var(--muted);margin-top:2px}
.lane a.nm:hover{text-decoration:underline}.lane.is-err .nm{font-weight:800}
.lane.met .nm{font-size:15px}
.rt .pill{width:100%;justify-content:flex-start}.rt.val{font-weight:700;font-size:21px;line-height:1.15;font-variant-numeric:tabular-nums}.rt.val small{display:block;font:12.5px var(--corpo);color:var(--muted)}
.trk{position:relative;height:64px}
.trk .g{position:absolute;top:0;bottom:0;border-left:1px solid var(--line)}.trk .g.d{border-left-color:var(--line2)}
.trk .ag{position:absolute;right:0;top:0;bottom:0;border-right:2px solid var(--brand-ink)}
.bar{position:absolute;border-radius:2px}
.bar.on{top:14px;height:12px;background:var(--ok-soft)}
.bar.err{top:8px;height:24px;min-width:8px;background:repeating-linear-gradient(135deg,var(--err) 0 5px,color-mix(in srgb,var(--err) 80%,#000) 5px 8px)}
.bar.wait{top:10px;height:20px;min-width:8px;background:repeating-linear-gradient(135deg,var(--ink) 0 2px,transparent 2px 6px);box-shadow:inset 0 0 0 2px var(--ink)}
.bar.off{top:17px;height:6px;background:var(--line2)}
.bar.att{top:29px;height:4px;background:var(--terracota)}
.sw{display:inline-block;width:22px;height:10px;border-radius:2px;margin-right:6px;vertical-align:-1px}
.sw.on{background:var(--ok-soft)}.sw.err{background:var(--err);height:14px;vertical-align:-3px}.sw.off{background:var(--line2);height:5px;vertical-align:1px}.sw.att{background:var(--terracota);height:5px;vertical-align:1px}
.sw.wait{background:repeating-linear-gradient(135deg,var(--ink) 0 2px,transparent 2px 6px);box-shadow:inset 0 0 0 2px var(--ink);height:12px}
/* marcadores */
.ic{width:14px;height:14px;flex:none;color:var(--ink)}.ic.err{color:var(--err)}.ic.warn{color:var(--brand-ink)}
.mk{position:absolute;top:36px;left:var(--x);margin-left:-14px;z-index:2}.mk:hover,.mk:focus-within,.mk.open{z-index:40}
.mk.l{left:auto;right:calc(100% - var(--x));margin-left:0;margin-right:-14px}
.mb{display:flex;align-items:center;gap:5px;height:28px;padding:0 7px;border:0;background:none;border-radius:14px;font-size:12px;white-space:nowrap;color:var(--ink);position:relative}
.mk.l .mb{flex-direction:row-reverse}
.mb::before{content:"";position:absolute;left:14px;top:-9px;height:9px;border-left:1px solid var(--line2)}
.mb:hover,.mk.open .mb{background:var(--surf2)}
.mb .n{font-size:11px;min-width:17px;height:17px;border-radius:9px;background:var(--ink);color:var(--bg);display:inline-flex;align-items:center;justify-content:center;padding:0 4px;margin-left:-2px}
.tip{display:none;position:absolute;top:100%;left:-6px;margin-top:4px;width:300px;background:var(--ink);color:var(--bg);border-radius:6px;padding:10px 12px;font-size:13.5px;line-height:1.4;box-shadow:0 8px 20px rgba(30,21,18,.3);white-space:normal;text-align:left}
:root[data-tema=escuro] .tip{background:var(--surf2);color:var(--ink);box-shadow:0 8px 20px rgba(0,0,0,.6),inset 0 0 0 1px var(--line2)}
.mk.tr .tip{left:auto;right:-6px}.mk.l .tip{left:auto;right:-6px}
.mk:hover .tip,.mk:focus-within .tip,.mk.open .tip{display:block}
.tip p+p{margin-top:8px;padding-top:8px;border-top:1px solid color-mix(in srgb,currentColor 25%,transparent)}.tip small{display:block;opacity:.78;font-size:12px;margin-top:3px}
.trk .vl{position:absolute;top:0;bottom:0;border-left:1px dashed var(--muted);z-index:0}.trk .vl.e{border-left:1px solid var(--err)}
.trk svg.sp{position:absolute;inset:4px 0;width:100%;height:calc(100% - 8px)}.sk-line{vector-effect:non-scaling-stroke}
/* legenda em duas linhas rotuladas */
.leg{margin:14px 0 0;font-size:13px;color:var(--muted);display:grid;gap:6px}.leg>div{display:flex;flex-wrap:wrap;gap:6px 20px;align-items:center}.leg b{color:var(--ink);width:62px;font-size:12.5px}
.leg span{display:inline-flex;align-items:center;gap:6px}
/* histórico */
.feed{list-style:none;position:relative}
.feed::before{content:"";position:absolute;left:68px;top:0;bottom:0;border-left:2px solid var(--line2)}
.feed li{display:grid;grid-template-columns:52px 32px 1fr;gap:0 4px;padding:10px 0;align-items:start}
.feed .h{font-family:var(--mono);font-size:13px;text-align:right;padding-top:3px}
.feed .ic{width:16px;height:16px;margin:3px 0 0 8px;background:var(--bg);padding:1px;position:relative}
.feed .t{font-weight:600}.feed .t small{display:block;font-weight:400;font-size:12.5px;color:var(--muted);margin-top:2px}
.feed .dia{display:block;padding:14px 0 2px 92px;font-family:var(--titulo);font-size:15px;letter-spacing:.1em;text-transform:uppercase;color:var(--muted)}
.feed li[hidden]{display:none}
/* abas e filtro: desenhos diferentes */
.tabs{display:flex;gap:26px;border-bottom:1px solid var(--line2);margin-top:22px}
.tabs button{border:0;background:none;padding:12px 2px 10px;font-weight:700;font-size:16px;border-bottom:3px solid transparent;margin-bottom:-1px;color:var(--muted)}
.tabs [aria-current]{border-bottom-color:var(--terracota);color:var(--ink)}
.filtro{display:flex;flex-wrap:wrap;align-items:center;gap:4px 6px;margin:14px 0 4px;font-size:13px;color:var(--muted)}
.filtro button{border:0;background:none;padding:6px 10px;min-height:32px;border-radius:6px;font-size:13px;color:var(--muted);text-decoration:underline;text-decoration-color:transparent}
.filtro button[aria-pressed=true]{background:var(--surf2);color:var(--ink);font-weight:700}
/* painéis laterais: peso menor que a régua */
.duas{display:grid;grid-template-columns:minmax(0,1fr) 320px;gap:48px;margin-top:26px}
.aside h3{font-size:13px;letter-spacing:.12em;text-transform:uppercase;color:var(--muted);font-family:var(--corpo);font-weight:700;margin:0 0 8px}
.aside section{border-top:1px solid var(--line2);padding:12px 0;margin-bottom:6px}
.aside dl{display:grid;grid-template-columns:104px 1fr;gap:5px 10px;font-size:14px}.aside dt{color:var(--muted)}
.rl{display:flex;justify-content:space-between;gap:10px;padding:7px 0;border-bottom:1px solid var(--line);font-size:14px}
.sec h2{font-family:var(--titulo);font-weight:400;font-size:21px;margin-bottom:6px}
.causa{display:grid;grid-template-columns:repeat(3,1fr);gap:0 28px;margin-top:26px;border-top:1px solid var(--line2)}.causa div{padding-top:12px}.causa b{font-family:var(--titulo);font-size:20px;font-weight:400;display:block;margin-top:2px}.causa p{margin-top:2px}.causa small{color:var(--muted);display:block;margin-top:4px;font-size:12.5px}
.hostbl{margin-top:26px}.hostbl>h2{font-family:var(--titulo);font-weight:400;font-size:24px;margin-bottom:2px}
.fatos{display:grid;grid-template-columns:repeat(4,1fr);gap:4px 28px;margin:10px 0 0;font-size:14px}.fatos dt{color:var(--muted);font-size:12.5px}.fatos dd{margin-bottom:6px}
.fatos{padding:0 0 18px calc(var(--c1) + var(--gap));border-bottom:1px solid var(--line2)}
.btns{display:flex;gap:10px;flex-wrap:wrap}
.acoes{display:flex;flex-direction:column;gap:10px}
@media(max-width:720px){
main{padding:14px 16px 28px}h1{font-size:26px}.cab-t .lead{font-size:15px}
.eixo,.lane{grid-template-columns:minmax(0,1fr) auto;gap:2px 10px}
.eixo>span{display:none}.eixo .reg{grid-column:1/-1;font-size:11px}
.lane .trk{grid-column:1/-1;order:3;height:64px}.lane .rt{text-align:right}.rt .pill{width:auto}
.lane{padding-top:10px}.lane.is-err{box-shadow:none;margin:0 -16px;padding-left:16px;padding-right:16px}
.lane .nm{font-size:16px}
.tip{position:fixed;left:16px;right:16px;bottom:76px;top:auto;width:auto;margin:0;z-index:50}
.mk.tr .tip,.mk.l .tip{left:16px;right:16px}
.leg b{width:100%}
.duas{grid-template-columns:1fr;gap:6px}.causa{grid-template-columns:1fr}.causa div{padding-bottom:10px}
.feed::before{left:56px}.feed li{grid-template-columns:42px 28px 1fr}.feed .dia{padding-left:78px}
.aside dl{grid-template-columns:96px 1fr}
.tabs{gap:18px;overflow-x:auto}.tabs button{white-space:nowrap}
.fatos{grid-template-columns:repeat(2,1fr);padding-left:0}
}
"""

# ---------- telas ----------
def frota():
    ordem = ['cutebook', 'relay', 'assessor', 'notebook', 'ledger']
    reg = V(lambda w, px: eixo(w, px) + ''.join(lane_estado(APP[n], w, px) for n in ordem))
    ev = feed([e for e in EVD if e['t'] >= NOW - 1440 and e['host'] == 'vps-b'], com_app=True)
    return f'''<main><div class="cab-t"><div><h1>Frota</h1><p class="lead"><b>cutebook está fora do ar desde 14:02.</b> relay reinicia depois de uma publicação; as outras três estão bem.</p></div>{JAN()}</div>
{reg}{LEG}
<div class="duas"><section class="sec"><h2>O que aconteceu</h2>{ev}</section>
<div class="aside"><section><h3>Agora, 14:10</h3><dl><dt>Host vps-b</dt><dd>RAM 61% · disco 21%</dd><dt>Daemon</dt><dd>28 de 64 MB</dd><dt>Trilha</dt><dd>íntegra · #4823</dd><dt>Caddy · Postgres</dt><dd>de pé</dd></dl></section>
<section><h3>Próximos</h3><div class="rl"><span>Backup de todas as apps</span><span class="mut">amanhã 03:00</span></div><div class="rl"><span>Certificado de cutebook.example.com</span><span class="mut">em 41 d</span></div></section></div></div></main>'''

def feed(evs, com_app=False, so_app=None):
    o = ''; ult = None
    for e in sorted(evs, key=lambda e: -e['t']):
        d = dia(e['t'])
        if d != ult: o += f'<li class="dia" aria-hidden="true">{d}</li>'; ult = d
        pref = ''
        if com_app: pref = ''
        num = f' · #{e["id"]}' if e.get('id') else ''
        o += (f'<li data-k="{GRUPO[e["k"]]}"><span class="h">{hhmm(e["t"])}</span>{ic(e["k"])}<span class="t">{esc(e["tx"])}<small class="mono">{esc(e["dt"])} · {esc(e["q"])}{num}</small></span></li>')
    return f'<ul class="feed">{o}</ul>'

def app():
    a = APP['cutebook']; vl = [(T('13:58'), ''), (T('14:02'), 'e')]
    def reg(w, px):
        return (eixo(w, px, '') + lane_estado(a, w, px, nome=False, rot='Estado')
                + lane_curva('Memória', 'limite 256 MB', '0 MB<small>pico 188 MB às 13:50</small>', MEM_CUTE, w, px, limite=256, top=256, vl=vl)
                + lane_curva('CPU', 'de 1 núcleo', '0%<small>antes: 12%</small>', CPU_CUTE, w, px, top=20, h=48, vl=vl))
    kv = lambda rows: ''.join(f'<dt>{k}</dt><dd>{v}</dd>' for k, v in rows)
    fl = ''.join(f'<button type="button" data-f="{k}" aria-pressed="{"true" if k == "tudo" else "false"}">{n}</button>' for k, n in [('tudo', 'Tudo'), ('estado', 'Estado'), ('deploy', 'Deploys'), ('env', 'Ambiente'), ('banco', 'Banco')])
    return f'''<main><p class="mut" style="font-size:14px"><a href="#frota">Frota</a> / cutebook</p>
<div class="cab-t"><div><h1 style="display:flex;gap:14px;align-items:center;flex-wrap:wrap">cutebook {pill("err", "Falhou")}</h1><p class="lead">Caiu às 14:02, quatro reinícios seguidos. A memória subiu até 188 MB antes da queda.</p></div>
<div class="btns"><button class="btn pri">Reiniciar</button><button class="btn">Voltar para v0.9.2</button><button class="btn">Parar</button></div></div>
<div style="display:flex;justify-content:flex-end;margin-bottom:6px">{JAN()}</div>
{V(reg)}{LEG}
<div class="duas" data-tabset><div><div class="tabs" role="tablist" aria-label="Seções de cutebook"><button data-tabbtn="hist" aria-current="page">Histórico</button><button data-tabbtn="logs">Logs</button><button data-tabbtn="ver">Versões e ambiente</button></div>
<div data-tab="hist"><div class="filtro" role="group" aria-label="Filtrar o histórico"><span>Mostrar:</span>{fl}</div>{feed(na_app("cutebook"))}<p style="margin-top:8px"><a href="#incidente">Ver a janela da queda das 14:02 em detalhe</a></p></div>
<div data-tab="logs" hidden><div style="margin-top:14px">{logbox(6)}</div><p class="mut" style="margin-top:8px;font-size:13px">Ao vivo por SSE; filtro por nível e texto.</p></div>
<div data-tab="ver" hidden><div class="aside" style="margin-top:14px"><section><h3>Versões</h3>{"".join(f'<div class="rl"><span><b class="mono">{v}</b> {esc(d)}</span><span class="mut">{"atual" if c else "voltar"}</span></div>' for v, d, c in RELEASES)}</section>
<section><h3>Ambiente</h3>{"".join(f'<div class="rl"><span class="mono">{k}</span><span>{esc(v)}{" · " + n if n else ""}</span></div>' for k, v, n in ENV)}</section></div></div></div>
<div class="aside"><section><h3>Agora</h3><dl>{kv([("Estado", "Falhou, saída 101"), ("Desde", "14:02"), ("Reinícios", "4"), ("Versão", "v0.9.3"), ("Porta", "3120"), ("Instâncias", "0 de 1")])}</dl></section>
<section><h3>Domínio e banco</h3><dl>{kv([("Domínio", "cutebook.example.com"), ("Cabeçalhos", "2 regras"), ("Banco", "cutebook · 312 MB"), ("Backup", "hoje 03:00")])}</dl></section></div></div></main>'''

def hosts():
    def serie(seed, lo, hi): return series(seed, 144, lo, hi)
    dados = {'vps-b': (serie(7, 40, 70), serie(9, 4, 30)), 'tupa': (serie(8, 12, 22), serie(11, 1, 8))}
    def reg(w, px):
        o = eixo(w, px, '')
        for h in HOSTS:
            ram, cpu = dados[h['n']]
            evs = [e for e in EVD if e['host'] == h['n']]
            o += (f''
                  f'<div class="lane"><span class="nm"><span>{h["n"]}</span><small>{h["sub"].split(" · ")[0]}</small></span><div class="trk" style="height:68px">{grade(w, px)}{markers(evs, w, px)}<i class="ag"></i></div><div class="rt"></div></div>'
                  + lane_curva('RAM', f'de {h["ram"][1]}', f'{h["ram"][0]}<small>{h["ram"][2]}%</small>', ram, w, px, top=100, h=56)
                  + lane_curva('CPU', f'carga {h["carga"]}', f'{h["cpu"]}', cpu, w, px, top=100, h=40)
                  + f'<dl class="fatos"><div><dt>Disco</dt><dd>{h["disco"][0]} de {h["disco"][1]}</dd></div><div><dt>No ar há</dt><dd>{h["up"]}</dd></div><div><dt>Apps</dt><dd>{h["run"]} de {h["apps"]} ativas</dd></div><div><dt>Postgres</dt><dd>{"de pé" if h["pg"] == "ok" else "parado"} · latência {h["lat"]}</dd></div></dl>')
        return o
    return f'<main><div class="cab-t"><div><h1>Hosts</h1><p class="lead">Mesma régua para os dois: o que aconteceu em um e no outro no mesmo momento.</p></div>{JAN()}</div>{V(reg)}{LEG}</main>'

def incidente():
    ev = [e for e in EVD if 'cutebook' in e['apps'] and e['t'] >= T('13:55') and e['k'] != 'reinicio']
    ev.append(dict(id=None, t=T('14:03'), k='reinicio', s='1º', tx='1º reinício automático: caiu logo em seguida.', dt='systemd: Scheduled restart job, contador 1', q='systemd', apps=['cutebook'], host='vps-b'))
    ev.append(dict(id=None, t=T('14:04'), k='reinicio', s='2º', tx='2º reinício automático: caiu de novo.', dt='senha recusada para o usuário "cutebook"', q='systemd', apps=['cutebook'], host='vps-b'))
    ev.append(dict(id=None, t=T('14:05'), k='reinicio', s='3º', tx='3º reinício automático: caiu de novo.', dt='contador 3', q='systemd', apps=['cutebook'], host='vps-b'))
    ev.append(dict(id=4822, t=T('14:06'), k='reinicio', s='4º', tx='4º reinício: o sistema desistiu e marcou a app como falha.', dt='estado failed · domínio responde 502', q='systemd', apps=['cutebook'], host='vps-b'))
    mem = [170, 174, 180, 186, 188, 186, 184, 0, 42, 0, 38, 0, 0, 0, 0, 0]
    vl = [(T('13:58'), ''), (T('14:02'), 'e')]
    def reg(w, px):
        a = APP['cutebook']
        estado = (f'<div class="lane is-err"><span class="nm"><span>Estado</span><small>janela de 15 min</small></span><div class="trk" style="height:70px">{grade(w, px)}'
                  f'{seg(0, T("14:02"), w, "on")}{seg(T("14:02"), None, w, "err")}{markers(ev, w, px)}<i class="ag"></i></div><div class="rt">{pill("err", "Falhou")}</div></div>')
        saude = ''.join(f'<i class="bar {"on" if T("13:55") + i < T("14:02") else "err"}" style="left:{i / 15 * 100 + .3:.2f}%;width:{100 / 15 - .6:.2f}%;top:{14 if T("13:55") + i < T("14:02") else 8}px;height:{12 if T("13:55") + i < T("14:02") else 24}px"></i>' for i in range(15))
        return (eixo(w, px, '') + estado
                + f'<div class="lane met"><span class="nm"><span>Saúde</span><small>uma checagem por minuto</small></span><div class="trk" style="height:40px">{grade(w, px)}{saude}<i class="ag"></i></div><div class="rt val">8 falhas<small>seguidas</small></div></div>'
                + lane_curva('Memória', 'limite 256 MB', '0 MB<small>pico 188 MB</small>', mem, w, px, limite=256, top=256, h=56, vl=vl))
    return f'''<main><p class="mut" style="font-size:14px"><a href="#frota">Frota</a> / <a href="#app">cutebook</a> / queda das 14:02</p>
<div class="cab-t"><div><h1 style="display:flex;gap:14px;flex-wrap:wrap;align-items:center">cutebook caiu às 14:02 {pill("err", "Falhou")}</h1><p class="lead">Janela de 13:55 a 14:10. Cada marca é um evento da trilha ou do sistema; toque para ver.</p></div></div>
{V(reg, ('inc',))}
<div class="causa"><div><span class="mut">13:58</span><b>Nova versão publicada</b><p>v0.9.3. A troca sem queda não foi possível e a app reiniciou.</p><small class="mono">sem URL de saúde · panel:alice</small></div>
<div><span class="mut">14:02 a 14:06</span><b>Quatro reinícios seguidos</b><p>A app não consegue entrar no banco: a senha foi recusada.</p><small class="mono">saída 101 · password authentication failed</small></div>
<div><span class="mut">14:06</span><b>O sistema desistiu</b><p>cutebook ficou fora do ar e o domínio responde erro 502.</p><small class="mono">estado failed</small></div></div>
<div class="duas"><section class="sec"><h2>Logs da janela</h2>{logbox(6)}</section>
<div class="aside"><section><h3>Agir</h3><div class="acoes"><button class="btn pri">Voltar para v0.9.2</button><button class="btn">Reiniciar</button><a class="btn" href="#app">Ver o ambiente (DATABASE_URL)</a></div></section></div></div></main>'''

body = SPRITE + '<div data-jan="24" id="raiz">' + ''.join(f'<div class="screen" data-screen="{k}">{f()}</div>' for k, f in [('frota', frota), ('app', app), ('hosts', hosts), ('incidente', incidente)]) + '</div><script src="c2.js"></script>'
import os; os.makedirs('../conceito-2', exist_ok=True)
html_ = page(2, 'Conceito 2 · Linha do tempo', CSS, body)
open('../conceito-2/index.html', 'w').write(html_)
