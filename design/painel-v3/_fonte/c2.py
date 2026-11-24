from lib import *
def P(hhmm, ontem=False):
    h, m = map(int, hhmm.split(':')); t = h * 60 + m
    return (t - 850 if ontem else t + 1440 - 850) / 1440 * 100
CSS = LOGCSS + """
.ch svg.sp,.lane svg.sp,.sobre svg.sp{width:100%;height:auto}:root[data-tema=escuro] .trk .b.up{opacity:.5}

main{width:100%;max-width:1320px;margin:0 auto;padding:24px 40px 56px}main *{min-width:0}
h1{font-family:var(--titulo);font-weight:400;font-size:34px;line-height:1.1}
.cab-t{display:flex;justify-content:space-between;align-items:end;gap:20px;flex-wrap:wrap;margin-bottom:14px}
.janela{display:flex;gap:0;border:2px solid var(--ink);border-radius:999px;overflow:hidden}.janela button{background:none;border:0;padding:0 16px;min-height:40px;font-family:var(--mono);font-size:13px}.janela [aria-pressed=true]{background:var(--ink);color:var(--bg)}
.eixo{display:grid;grid-template-columns:150px 1fr 120px;gap:0 16px;align-items:end;font-family:var(--mono);font-size:12px;color:var(--muted)}
.eixo .reg{position:relative;height:30px;border-bottom:2px solid var(--ink)}
.eixo .reg span{position:absolute;bottom:4px;transform:translateX(-50%);white-space:nowrap}
.eixo .reg span::after{content:"";position:absolute;left:50%;bottom:-6px;height:6px;border-left:1px solid var(--ink)}
.lane{display:grid;grid-template-columns:150px 1fr 120px;gap:0 16px;align-items:center;padding:8px 0;border-bottom:1px solid var(--line)}
.lane .nm{font-weight:700;font-size:17px;text-decoration:none;display:flex;flex-direction:column;line-height:1.2}.lane .nm small{font-weight:400;font-size:12px;color:var(--muted);font-family:var(--mono)}
.lane .nm:hover{text-decoration:underline}
.trk{position:relative;height:38px;background:repeating-linear-gradient(90deg,transparent 0 calc(16.66% - 1px),var(--line) calc(16.66% - 1px) 16.66%)}
.trk .b{min-width:3px;position:absolute;top:11px;height:16px;border-radius:2px;background:var(--ink)}
.trk .b.err{background:repeating-linear-gradient(135deg,var(--err) 0 6px,transparent 6px 9px);box-shadow:inset 0 0 0 2px var(--err)}
.trk .b.off{background:var(--line2)}.trk .b.warn{background:var(--terracota);opacity:.85}.trk .b.wait{background:transparent;box-shadow:inset 0 0 0 2px var(--ink)}
.trk .b.up{background:var(--ink);opacity:.9}
.trk .m{position:absolute;top:2px;width:14px;height:34px;transform:translateX(-7px);display:flex;flex-direction:column;align-items:center;font-size:10px}
.trk .m::before{content:"";width:2px;flex:1;background:var(--brand-ink)}.trk .m::after{content:attr(data-g);font-family:var(--mono);font-size:10px;position:absolute;top:-8px;background:var(--bg);color:var(--ink);padding:0 2px}
.trk .m.f::before{background:var(--err)}.trk .m.d::before{background:var(--ink);width:3px}
.trk .agora{position:absolute;top:-4px;bottom:-4px;right:0;border-right:2px solid var(--brand-ink)}
.lane .rt{font-size:13px;color:var(--muted)}
.leg{display:flex;gap:18px;flex-wrap:wrap;font-size:13px;color:var(--muted);margin:12px 0 0}.leg span::before{content:"";display:inline-block;width:14px;height:10px;margin-right:6px;background:var(--ink);vertical-align:-1px}
.leg .e::before{background:var(--err)}.leg .w::before{background:var(--terracota)}.leg .o::before{background:var(--line2)}.leg .mk::before{width:2px;height:14px;background:var(--brand-ink)}
.feed{list-style:none;position:relative;margin-top:8px}
.feed::before{content:"";position:absolute;left:62px;top:0;bottom:0;border-left:3px double var(--ink)}
.feed li{display:grid;grid-template-columns:50px 26px 1fr;gap:10px;padding:9px 0;align-items:start}
.feed .h{font-family:var(--mono);font-size:13px;text-align:right;padding-top:2px}.feed .dot{width:16px;height:16px;background:var(--bg);border:3px solid var(--ink);border-radius:50%;margin:3px 0 0 3px;position:relative;z-index:1}
.feed .err .dot{border-color:var(--err);border-radius:0;transform:rotate(45deg);background:var(--err)}.feed .warn .dot{border-color:var(--terracota)}
.feed b{display:block}.feed .o{font-size:13px;color:var(--muted)}
.feed .dia{font-family:var(--titulo);font-size:15px;letter-spacing:.1em;text-transform:uppercase;padding:14px 0 2px 86px;color:var(--muted)}
.chips{display:flex;gap:8px;flex-wrap:wrap;margin:10px 0}
.chips button{min-height:40px;border-radius:999px;border:2px solid var(--line2);background:none;padding:0 16px;font-weight:600}.chips [aria-current]{background:var(--ink);color:var(--bg);border-color:var(--ink)}
.duas{display:grid;grid-template-columns:1fr 360px;gap:40px;margin-top:18px}
.card{border-top:3px solid var(--ink);padding-top:10px;margin-bottom:22px}.card h3{font-family:var(--titulo);font-weight:400;font-size:18px;letter-spacing:.08em;text-transform:uppercase;margin-bottom:8px}
.card dl{display:grid;grid-template-columns:110px 1fr;gap:5px 10px;font-size:14px}.card dt{color:var(--muted)}
.rl{display:flex;justify-content:space-between;gap:10px;padding:7px 0;border-bottom:1px solid var(--line);font-size:14px}
.ch{border-top:1px solid var(--line);padding:10px 0}.ch .v{font-family:var(--titulo);font-size:24px}
.sobre{position:relative}.sobre .trk{position:absolute;inset:0;height:100%;background:none;pointer-events:none}.sobre .trk .m{top:0;height:100%}
.zoom .trk{height:50px}.zoom .eixo .reg span{font-size:11px}
.causa{display:grid;grid-template-columns:repeat(3,1fr);gap:0;margin-top:20px;border-top:3px solid var(--ink)}.causa div{padding:12px 18px 0 0}.causa b{font-family:var(--titulo);font-size:20px;font-weight:400;display:block}.causa small{color:var(--muted);display:block}
@media(max-width:720px){
main{padding:14px 16px 28px}h1{font-size:26px}
.eixo,.lane{grid-template-columns:1fr auto;gap:2px 8px}.eixo>:first-child,.eixo>:last-child{display:none}.eixo .reg{grid-column:1/-1}.lane .trk{grid-column:1/-1;order:3}.lane .rt{text-align:right}
.duas,main .duas[style]{grid-template-columns:1fr!important;gap:6px}.lane[style],.eixo[style]{grid-template-columns:1fr!important}.causa{grid-template-columns:1fr}.feed::before{left:54px}.feed li{grid-template-columns:42px 24px 1fr;gap:8px}.feed .dia{padding-left:76px}
.card dl{grid-template-columns:96px 1fr}.eixo .reg span:nth-child(even){display:none}
}
"""
def eixo(ticks=None, lab=None):
    ticks = ticks or [('18:00', True), ('22:00', True), ('02:00', False), ('06:00', False), ('10:00', False), ('14:00', False)]
    sp = ''.join(f'<span style="left:{P(t,o):.2f}%">{t}</span>' for t, o in ticks)
    return f'<div class="eixo"><span>{lab or "app"}</span><div class="reg">{sp}</div><span></span></div>'
def band(a, b, cls, ao=False, bo=False):
    l = P(a, ao)
    if not b: return f'<i class="b {cls}" style="left:{l:.2f}%;right:0;min-width:16px"></i>'
    r = P(b, bo)
    return f'<i class="b {cls}" style="left:{l:.2f}%;width:{r-l:.2f}%"></i>'
def mk(t, g='', cls='', o=False, title=''):
    return f'<i class="m {cls}" data-g="{g}" style="left:{P(t,o):.2f}%" title="{esc(title or t)}"></i>'
LANES = {
 'cutebook': band('13:00','14:02','up',True)[:0] + band('14:10','14:02','up')[:0] + '<i class="b up" style="left:0;width:%.2f%%"></i>' % P('14:02') + band('14:02', None, 'err') + mk('13:58', 'D', 'd', title='deploy v0.9.3') + mk('03:00', 'B', '', title='backup'),
 'relay': '<i class="b up" style="left:0;width:%.2f%%"></i>' % P('14:08') + band('14:08', None, 'wait') + mk('13:41', 'D', 'd', title='deploy v1.2.0') + mk('03:00', 'B'),
 'assessor': '<i class="b up" style="left:0;width:%.2f%%"></i>' % P('22:10', True) + band('22:10', None, 'warn', True) + mk('11:20', 'E', '', title='env alterado') + mk('03:00', 'B'),
 'notebook': '<i class="b up" style="left:0;width:100%"></i>' + mk('03:00', 'B') + mk('08:30', 'D', 'd', title='deploy'),
 'ledger': '<i class="b up" style="left:0;width:%.2f%%"></i>' % P('19:40', True) + band('19:40', None, 'off', True) + mk('19:40', 'P', 'd', True, 'parada pelo dono'),
}
def lane(a, link='#app'):
    return f'<div class="lane"><a class="nm" href="{link}">{a["n"]}<small>{a["rel"]} · {a["stl"].lower()}</small></a><div class="trk">{LANES[a["n"]]}<i class="agora"></i></div><div class="rt">{pill(a["st"],a["stl"])}</div></div>'
LEG = '<div class="leg"><span>no ar</span><span class="e">fora do ar</span><span class="w">memória &gt; 80%</span><span class="o">parada</span><span>reiniciando (contorno)</span><span class="mk">D deploy · B backup · E env · P parada</span></div>'
def frota():
    lanes = ''.join(lane(APP[n]) for n in ['cutebook', 'relay', 'assessor', 'notebook', 'ledger'])
    ev = ''.join(f'<li class="{t}"><span class="h">{h}</span><span class="dot"></span><span>{esc(x)}</span></li>' for h, t, x in EVENTS)
    return f'''<main><div class="cab-t"><div><h1>Frota, últimas 24 h</h1><p class="mut">Agora é 14:10. Uma app fora do ar desde 14:02; 1 deploy em curso.</p></div>
<div class="janela" role="group" aria-label="Janela de tempo"><button aria-pressed="false">1 h</button><button aria-pressed="true">24 h</button><button aria-pressed="false">7 d</button></div></div>
{eixo()}{lanes}{LEG}
<div class="duas"><div><div class="card"><h3>O que aconteceu hoje</h3><ul class="feed">{ev}</ul></div></div>
<div><div class="card"><h3>Agora</h3><dl><dt>Host vps-b</dt><dd>RAM 61% · disco 21%</dd><dt>Daemon</dt><dd>28 de 64 MB</dd><dt>Cadeia</dt><dd>íntegra · #4821</dd><dt>Caddy · Postgres</dt><dd>de pé</dd></dl></div>
<div class="card"><h3>Próximos</h3><div class="rl"><span>Backup de todas as apps</span><span class="mut">amanhã 03:00</span></div><div class="rl"><span>Certificado cutebook.example.com</span><span class="mut">em 41 d</span></div></div></div></div></main>'''
def feedfull():
    rows = [('hoje', None, None)] + [(h, t, x) for h, t, x in EVENTS] + [('ontem', None, None), ('22:10', 'warn', 'assessor: memória passou de 80% do limite (205 de 256 MB)'), ('19:40', '', 'ledger parada por panel:alice'), ('18:12', '', 'deploy cutebook v0.9.2 por panel:alice')]
    o = ''
    for h, t, x in rows:
        if t is None: o += f'<li class="dia" style="display:block;padding:14px 0 2px 86px;font-family:var(--titulo);letter-spacing:.1em;text-transform:uppercase;color:var(--muted);font-size:15px">{h}</li>'
        else:
            who = {'14:06': 'systemd', '14:02': 'systemd', '13:58': 'panel:alice', '13:41': 'mcp:agente-ci', '11:20': 'cli:alice'}.get(h, 'sistema')
            o += f'<li class="{t}"><span class="h">{h}</span><span class="dot"></span><span><b>{esc(x)}</b><span class="o">{who} · #{4821 - EVENTS.index((h,t,x)) if (h,t,x) in EVENTS else "—"}</span></span></li>'
    return f'<ul class="feed">{o}</ul>'
def app():
    a = APP['cutebook']
    kv = lambda rows: ''.join(f'<dt>{k}</dt><dd>{v}</dd>' for k, v in rows)
    return f'''<main><p class="mut" style="font-size:14px"><a href="#frota">Frota</a> / cutebook</p>
<div class="cab-t"><h1 style="display:flex;gap:14px;align-items:center;flex-wrap:wrap">cutebook {pill("err","Falhou")}</h1><div style="display:flex;gap:10px;flex-wrap:wrap"><button class="btn pri">Reiniciar</button><button class="btn">Voltar para v0.9.2</button><button class="btn">Parar</button></div></div>
{eixo()}{lane(a,"#app")}
<div data-tabset><div class="chips" role="tablist" aria-label="Lentes de cutebook"><button data-tabbtn="tudo" aria-current="page">Tudo</button><button data-tabbtn="metricas">Métricas</button><button data-tabbtn="logs">Logs</button><button data-tabbtn="estado">Estado atual</button></div>
<div class="duas"><div>
<div data-tab="tudo"><div class="chips" aria-label="Filtro do que entra na linha do tempo"><button aria-current="true">Tudo</button><button>Estado</button><button>Deploys</button><button>Ambiente</button><button>Banco</button></div>{feedfull()}</div>
<div data-tab="metricas" hidden><div class="ch"><span class="mut">Memória · limite 256 MB</span><div class="v">0 MB <small class="mut" style="font-size:13px;font-family:var(--corpo)">pico 188 MB às 13:50</small></div><div class="sobre">{spark(a["mem_s"],900,90,256)}<div class="trk">{mk("13:58","D","d")}{mk("14:02","","f")}</div></div></div>
<div class="ch"><span class="mut">CPU</span><div class="v">0%</div><div class="sobre">{spark(a["cpu_s"],900,70)}<div class="trk">{mk("13:58","D","d")}{mk("14:02","","f")}</div></div></div>
<div class="ch"><span class="mut">Health 24 h</span><div>{health(a["mark"],900,22)}</div></div></div>
<div data-tab="logs" hidden>{logbox(6)}<p class="mut" style="margin-top:8px;font-size:13px">Ao vivo por SSE; filtro por nível e texto.</p></div>
<div data-tab="estado" hidden><div class="card"><h3>Release</h3>{"".join(f'<div class="rl"><span><b class="mono">{v}</b> {esc(d)}</span><span class="mut">{"atual" if c else "voltar"}</span></div>' for v,d,c in RELEASES)}</div>
<div class="card"><h3>Ambiente</h3>{"".join(f'<div class="rl"><span class="mono">{k}</span><span>{esc(v)}</span></div>' for k,v,n in ENV)}</div></div></div>
<div><div class="card"><h3>Agora</h3><dl>{kv([("Estado","Falhou, saída 101"),("Desde","14:02"),("Reinícios","4"),("Release","v0.9.3"),("Porta","3120"),("Instâncias","0 de 1")])}</dl></div>
<div class="card"><h3>Domínio e banco</h3><dl>{kv([("Domínio","cutebook.example.com"),("Cabeçalhos","2 regras"),("Banco","cutebook · 312 MB"),("Backup","hoje 03:00")])}</dl></div></div></div></div></main>'''
def hosts():
    cards = ''
    for h in HOSTS:
        s = spark(series(7 if h['here'] else 8, 40, 30, 70 if h['here'] else 20), 900, 60, top=100)
        cards += f'''<section class="card"><h3>{h["n"]} <span class="mut" style="letter-spacing:0;font-family:var(--corpo);font-size:14px;text-transform:none">{h["sub"]}</span></h3>
<div class="duas" style="grid-template-columns:1fr 280px;margin:0;gap:30px"><div><div class="ch" style="border:0;padding-top:0"><span class="mut">RAM 24 h</span> <b>{h["ram"][0]} de {h["ram"][1]}</b>{s}</div>
<div class="trk" style="height:30px;margin-top:4px">{"".join(f'<i class="b up" style="left:0;width:100%;opacity:.35;top:8px;height:10px"></i>')}{mk("14:02","","f") if h["here"] else ""}{mk("13:41","D","d") if h["here"] else ""}</div></div>
<dl style="display:grid;grid-template-columns:100px 1fr;gap:4px 8px;font-size:14px"><dt class="mut">Disco</dt><dd>{h["disco"][2]}%</dd><dt class="mut">CPU · carga</dt><dd>{h["cpu"]} · {h["carga"]}</dd><dt class="mut">No ar há</dt><dd>{h["up"]}</dd><dt class="mut">Apps</dt><dd>{h["run"]} de {h["apps"]} ativas</dd><dt class="mut">Postgres</dt><dd>{"de pé" if h["pg"]=="ok" else "parado"}</dd><dt class="mut">Latência</dt><dd>{h["lat"]}</dd></dl></div></section>'''
    return f'<main><div class="cab-t"><h1>Hosts, mesma régua de tempo</h1></div><p class="mut" style="margin-bottom:14px">Dois hosts alinhados na mesma janela de 24 h: o que subiu em um e o que aconteceu no outro no mesmo momento.</p>{cards}</main>'
def incidente():
    a = APP['cutebook']
    z = [('13:55', None), ('14:00', None), ('14:05', None), ('14:10', None)]
    def Z(t): h, m = map(int, t.split(':')); return (h * 60 + m - (13 * 60 + 55)) / 15 * 100
    sp = ''.join(f'<span style="left:{Z(t):.1f}%">{t}</span>' for t, _ in z)
    mk2 = lambda t, g, c='': f'<i class="m {c}" data-g="{g}" style="left:{Z(t):.1f}%"></i>'
    return f'''<main class="zoom"><p class="mut" style="font-size:14px"><a href="#frota">Frota</a> / <a href="#app">cutebook</a> / incidente</p>
<div class="cab-t"><div><h1 style="display:flex;gap:14px;flex-wrap:wrap;align-items:center">cutebook caiu às 14:02 {pill("err","Falhou")}</h1><p class="mut">Janela ampliada: 13:55 a 14:10 (15 min). Cada marca é um evento da auditoria ou do systemd.</p></div></div>
<div class="eixo" style="grid-template-columns:150px 1fr 0"><span></span><div class="reg">{sp}</div><span></span></div>
<div class="lane" style="grid-template-columns:150px 1fr 0"><b>estado</b><div class="trk"><i class="b up" style="left:0;width:{Z("14:02"):.1f}%"></i><i class="b err" style="left:{Z("14:02"):.1f}%;width:{100-Z("14:02"):.1f}%"></i>{mk2("13:58","D","d")}{mk2("14:02","1","f")}{mk2("14:03","2","f")}{mk2("14:04","3","f")}{mk2("14:06","4","f")}</div><span></span></div>
<div class="lane" style="grid-template-columns:150px 1fr 0"><b>memória</b><div>{spark(a["mem_s"][-20:],900,50,256)}</div><span></span></div>
<div class="lane" style="grid-template-columns:150px 1fr 0"><b>health</b><div>{health("o"*6+"f"*18,900,16)}</div><span></span></div>
<div class="causa"><div><span class="mut">13:58</span><b>Deploy v0.9.3</b><small>sem URL de saúde: caiu para reinício. Por panel:alice.</small></div>
<div><span class="mut">14:02 a 14:06</span><b>4 reinícios, saída 101</b><small>senha recusada para o usuário cutebook no Postgres.</small></div>
<div><span class="mut">14:06</span><b>systemd desiste</b><small>estado failed; domínio responde 502.</small></div></div>
<div class="duas"><div><div class="card" style="margin-top:22px"><h3>Logs da janela</h3>{logbox(6)}</div></div>
<div><div class="card" style="margin-top:22px"><h3>Agir</h3><div style="display:flex;flex-direction:column;gap:10px"><button class="btn pri">Voltar para v0.9.2</button><button class="btn">Reiniciar</button><a class="btn" href="#app">Ver ambiente (DATABASE_URL)</a></div></div></div></div></main>'''
body = ''.join(f'<div class="screen" data-screen="{k}">{f()}</div>' for k, f in [('frota', frota), ('app', app), ('hosts', hosts), ('incidente', incidente)])
import os; os.makedirs('../conceito-2', exist_ok=True)
open('../conceito-2/index.html', 'w').write(page(2, 'Conceito 2 · Linha do tempo', CSS, body))
