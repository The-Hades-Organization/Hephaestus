from lib import *
CSS = LOGCSS + """
main{width:100%;max-width:1320px;margin:0 auto;padding:22px 40px 56px}main *{min-width:0}
h1{font-family:var(--titulo);font-weight:400;font-size:32px;line-height:1.1}
.hostbar{display:grid;grid-template-columns:230px 1fr;gap:34px;margin-top:16px}
.hlist{border-top:3px solid var(--ink);align-self:start}
.hlist button{display:block;width:100%;text-align:left;background:none;border:0;border-bottom:1px solid var(--line);padding:12px 8px 12px 14px;border-left:6px solid transparent;min-height:64px}
.hlist b{font-family:var(--titulo);font-weight:400;font-size:22px;display:flex;justify-content:space-between;align-items:center}.hlist small{display:block;color:var(--muted);font-size:13px}.hlist [aria-current]{border-left-color:var(--terracota);background:var(--surf)}
.vit{display:grid;grid-template-columns:repeat(5,1fr);gap:0;border:2px solid var(--ink);border-radius:10px;overflow:hidden}
.vit div{padding:10px 14px;border-right:1px solid var(--line2)}.vit div:last-child{border:0}.vit dt{font-size:11.5px;letter-spacing:.1em;text-transform:uppercase;color:var(--muted)}.vit dd{font-weight:700;font-size:17px}.vit .bar{display:block;height:5px;background:var(--line);margin-top:6px;border-radius:3px}.vit .bar i{display:block;height:100%;background:var(--ink);border-radius:3px}
.map{margin-top:20px}.mhead,.mrow{display:grid;grid-template-columns:minmax(0,1fr) 54px minmax(0,1.5fr) 54px minmax(0,1fr);align-items:center}
.mhead{font-family:var(--mono);font-size:11.5px;letter-spacing:.08em;text-transform:uppercase;color:var(--muted);padding-bottom:6px}
.mrow{padding:7px 0}
.nodo{border:2px solid var(--ink);border-radius:10px;padding:10px 14px;background:var(--bg);display:block;text-decoration:none}
.nodo.app{background:var(--surf)}.nodo.err{border-color:var(--err);box-shadow:inset 6px 0 0 var(--err)}.nodo.wait{border-style:dashed}.nodo.off{border-color:var(--line2);color:var(--muted)}.nodo.vaz{border:2px dashed var(--line2);color:var(--muted)}
.nodo .t{display:flex;justify-content:space-between;gap:8px;align-items:center;flex-wrap:wrap}.nodo b{font-size:17px}.nodo .s{font-family:var(--mono);font-size:12px;color:var(--muted);margin-top:3px;display:flex;gap:12px;flex-wrap:wrap}
.nodo .gv{display:flex;gap:10px;align-items:center;margin-top:6px;font-size:12.5px;color:var(--muted)}.nodo .gv b{font-size:13px;color:var(--ink)}
.lig{height:2px;background:var(--ink);position:relative;margin:0 -2px}.lig.q{background:repeating-linear-gradient(90deg,var(--err) 0 6px,transparent 6px 10px);height:3px}.lig.q::after{content:"✕";position:absolute;left:50%;top:50%;transform:translate(-50%,-50%);background:var(--bg);color:var(--err);font-weight:900;padding:0 3px;line-height:1}.lig.n{background:var(--line2)}
.rodape{margin-top:14px;color:var(--muted);font-size:13px}
.espinha{position:relative;margin-top:16px;padding-left:34px}.espinha::before{content:"";position:absolute;left:11px;top:14px;bottom:14px;border-left:3px solid var(--ink)}
.cam{position:relative;border:2px solid var(--ink);border-radius:10px;padding:14px 18px;margin-bottom:22px;background:var(--bg)}
.cam::before{content:"";position:absolute;left:-30px;top:20px;width:20px;height:20px;border-radius:50%;background:var(--bg);border:4px solid var(--ink)}.cam.err::before{background:var(--err);border-color:var(--err);border-radius:3px;transform:rotate(45deg)}.cam.err{border-color:var(--err)}
.cam h2{font-family:var(--titulo);font-weight:400;font-size:21px;letter-spacing:.06em;text-transform:uppercase;display:flex;justify-content:space-between;align-items:center;gap:10px;flex-wrap:wrap;margin-bottom:8px}.cam h2 small{font-family:var(--mono);font-size:12px;letter-spacing:0;text-transform:none;color:var(--muted)}
.kv{display:grid;grid-template-columns:140px 1fr;gap:5px 14px}.kv dt{color:var(--muted)}
.rl{display:flex;justify-content:space-between;gap:10px;padding:7px 0;border-bottom:1px solid var(--line);flex-wrap:wrap;align-items:center}
table.t{width:100%;border-collapse:collapse}.t th{font-family:var(--mono);font-size:11.5px;text-transform:uppercase;letter-spacing:.08em;color:var(--muted);text-align:left;padding:4px 10px 6px 0;border-bottom:1px solid var(--line2)}.t td{padding:8px 10px 8px 0;border-bottom:1px solid var(--line)}
.acoes{display:flex;gap:10px;flex-wrap:wrap}
.dois{display:grid;grid-template-columns:1fr 1fr;gap:26px}
.cam svg.sp{max-width:100%;height:auto}.chv{font-family:var(--titulo);font-size:22px}
.cmp{display:grid;grid-template-columns:1fr 1fr;gap:30px}
@media(max-width:720px){
main{padding:14px 16px 28px}h1{font-size:26px}.hostbar{grid-template-columns:1fr;gap:14px}.hlist{display:grid;grid-template-columns:1fr 1fr;border-top:0;gap:8px}.hlist button{border:2px solid var(--line2);border-radius:10px;padding:8px 10px}.hlist [aria-current]{border-color:var(--ink);border-left-width:2px}
.vit{grid-template-columns:1fr 1fr}.vit div{border-bottom:1px solid var(--line2)}
.mhead{display:none}.mrow{grid-template-columns:1fr;gap:0}.mrow .lig{width:2px;height:12px;margin:0 0 0 24px}.mrow .lig.q::after{left:50%}.nodo{padding:9px 12px}
.dois,.cmp{grid-template-columns:1fr}.kv{grid-template-columns:105px 1fr}.espinha{padding-left:26px}.cam::before{left:-24px}.cam{padding:12px 14px}.espinha::before{left:8px}
}
"""
def vit(h):
    return (f'<dl class="vit"><div><dt>RAM</dt><dd>{h["ram"][0]} <span class="mut" style="font-weight:400">de {h["ram"][1]}</span></dd><span class="bar"><i style="width:{h["ram"][2]}%"></i></span></div>'
            f'<div><dt>Disco</dt><dd>{h["disco"][2]}%</dd><span class="bar"><i style="width:{h["disco"][2]}%"></i></span></div><div><dt>CPU · carga</dt><dd>{h["cpu"]} · {h["carga"]}</dd></div>'
            f'<div><dt>Daemon</dt><dd>{h["daemon"]}</dd></div><div><dt>No ar</dt><dd>{h["up"]}</dd></div></dl>')
def mrow(a):
    cls = {'err': 'err', 'wait': 'wait', 'off': 'off'}.get(a['st'], '')
    lig1 = 'q' if a['st'] == 'err' else ('n' if a['st'] == 'off' else '')
    dom = f'<span class="nodo dom {"off" if a["st"]=="off" else ""}"><span class="t"><b class="mono" style="font-size:14px">{a["dom"]}</b></span><span class="s">{"502 desde 14:02" if a["st"]=="err" else ("TLS ok" if a["st"]!="off" else "sem rota")}</span></span>'
    ap = (f'<a class="nodo app {cls}" href="#app"><span class="t"><b>{a["n"]}</b>{pill(a["st"],a["stl"])}</span><span class="s"><span>{a["rel"]}</span><span>:{a["port"]}</span><span>inst. {a["inst"]}</span></span>'
          f'<span class="gv">{spark(a["mem_s"],70,18,a["lim"])}<b>{a["mem"]} MB</b> de {a["lim"]}</span></a>')
    db = (f'<span class="nodo"><span class="t"><b>{a["db"]}</b></span><span class="s"><span>{a["dbsz"]}</span><span>backup {a["bk"]}</span></span></span>' if a['db'] != '—' else '<span class="nodo vaz"><span class="s">sem banco</span></span>')
    lig2 = '' if a['db'] == '—' else ''
    return f'<div class="mrow">{dom}<i class="lig {lig1}"></i>{ap}<i class="lig {"n" if a["db"]=="—" else ""}"></i>{db}</div>'
def mapa(apps):
    return '<div class="map"><div class="mhead"><span>Entrada · Caddy</span><span></span><span>Apps · systemd</span><span></span><span>Dados · Postgres</span></div>' + ''.join(mrow(a) for a in apps) + '</div>'
def frota():
    hl = ''.join(f'<button {"aria-current=page" if h["here"] else ""} data-tabbtn="{h["n"]}"><b>{h["n"]} {pill("err","1 falhou") if h["here"] else pill("ok","ok")}</b><small>{h["sub"]}</small></button>' for h in HOSTS)
    return f'''<main><h1>Frota</h1><div class="hostbar" data-tabset><div class="hlist" role="tablist" aria-label="Hosts">{hl}</div><div>
<div data-tab="vps-b">{vit(HOSTS[0])}{mapa([APP[n] for n in ["cutebook","relay","assessor","notebook","ledger"]])}<p class="rodape">Linha tracejada vermelha: a rota existe, mas a app não responde. Clique numa app para ver a pilha dela.</p></div>
<div data-tab="tupa" hidden>{vit(HOSTS[1])}<div class="map"><div class="mhead"><span>Entrada · Caddy</span><span></span><span>Apps · systemd</span><span></span><span>Dados · Postgres</span></div>
<div class="mrow"><span class="nodo dom"><b class="mono" style="font-size:14px">vitrine.tupa.dev</b><span class="s">TLS ok</span></span><i class="lig"></i><span class="nodo app"><span class="t"><b>vitrine</b>{pill("ok","Ativa")}</span><span class="s"><span>v3.1.0</span><span>:4000</span></span></span><i class="lig n"></i><span class="nodo vaz"><span class="s">sem banco</span></span></div>
<div class="mrow"><span class="nodo dom"><b class="mono" style="font-size:14px">agenda.tupa.dev</b><span class="s">TLS ok</span></span><i class="lig"></i><span class="nodo app"><span class="t"><b>agenda</b>{pill("ok","Ativa")}</span><span class="s"><span>v0.7.2</span><span>:4100</span></span></span><i class="lig n"></i><span class="nodo vaz"><span class="s">Postgres parado</span></span></div></div></div>
</div></div></main>'''
def app():
    a = APP['cutebook']
    return f'''<main><p class="mut" style="font-size:14px"><a href="#frota">Frota</a> / vps-b / cutebook</p>
<div style="display:flex;justify-content:space-between;gap:16px;flex-wrap:wrap;align-items:center"><h1 style="display:flex;gap:14px;align-items:center;flex-wrap:wrap">cutebook {pill("err","Falhou")}</h1><div class="acoes"><button class="btn pri">Reiniciar</button><button class="btn">Voltar para v0.9.2</button><button class="btn">Parar</button></div></div>
<div class="espinha">
<section class="cam"><h2>Domínio <small>Caddy · vps-b</small></h2><div class="rl"><span class="mono">cutebook.example.com</span><span>{pill("err","502")}</span></div>{"".join(f'<div class="rl"><span class="mono mut">{esc(h)}</span></div>' for d,h in HEADERS)}<div class="rl"><span class="mut">Aliases</span><span>nenhum</span></div></section>
<section class="cam err"><h2>Instâncias <small>systemd · unidade cutebook.service</small></h2><div style="overflow:auto"><table class="t"><thead><tr><th>#</th><th>Porta</th><th>Estado</th><th>Memória</th><th>Reinícios</th></tr></thead><tbody><tr><td>1</td><td class="mono">3120</td><td>{pill("err","Falhou")}</td><td>—</td><td>4</td></tr></tbody></table></div><div style="margin-top:10px">{logbox(4)}</div></section>
<section class="cam"><h2>Release <small>v0.9.3 · /srv/apps/cutebook/releases</small></h2>{"".join(f'<div class="rl"><span><b class="mono">{v}</b> <span class="mut">{esc(d)}</span></span><span class="mut">{"atual" if c else "voltar"}</span></div>' for v,d,c in RELEASES)}<p class="mut" style="margin-top:8px;font-size:13px">Estratégia: reinício (sem URL de saúde).</p></section>
<section class="cam"><h2>Ambiente <small>0600 · valores não voltam</small></h2>{"".join(f'<div class="rl"><span class="mono">{k}</span><span>{esc(v)} <span class="mut">{esc(n)}</span></span></div>' for k,v,n in ENV)}</section>
<section class="cam"><h2>Banco <small>Postgres · vps-b</small></h2><div class="dois"><dl class="kv"><dt>Banco</dt><dd>cutebook</dd><dt>Tamanho</dt><dd>312 MB</dd><dt>Backup</dt><dd>hoje 03:00</dd><dt>Retenção</dt><dd>14 dias</dd></dl><div class="acoes" style="align-content:start"><button class="btn">Fazer backup agora</button><button class="btn danger">Restaurar…</button></div></div></section>
<section class="cam"><h2>Medidas <small>24 h</small></h2><div class="dois"><div><span class="mut">Memória, limite 256 MB</span>{spark(a["mem_s"],400,50,256)}</div><div><span class="mut">CPU</span>{spark(a["cpu_s"],400,50)}</div></div><div style="margin-top:8px"><span class="mut">Health</span>{health(a["mark"],400,16)}</div></section>
</div></main>'''
def hosts():
    cols = ''
    for h, names in zip(HOSTS, [["cutebook", "relay", "assessor", "notebook", "ledger"], []]):
        inner = ''.join(f'<div class="rl"><span><b>{n}</b></span>{pill(APP[n]["st"],APP[n]["stl"])}</div>' for n in names) if names else f'<div class="rl"><span><b>vitrine</b></span>{pill("ok","Ativa")}</div><div class="rl"><span><b>agenda</b></span>{pill("ok","Ativa")}</div>'
        cols += f'''<section class="cam{" err" if h["here"] else ""}" style="margin:0"><h2>{h["n"]} <small>{h["sub"]}</small></h2>{vit(h).replace("repeat(5,1fr)","1fr")}
<dl class="kv" style="margin:14px 0 8px"><dt>Versão</dt><dd>{h["ver"]}</dd><dt>Caddy</dt><dd>{pill("ok","de pé")}</dd><dt>Postgres</dt><dd>{pill("ok","de pé") if h["pg"]=="ok" else pill("off","parado")}</dd><dt>Latência</dt><dd>{h["lat"]}</dd></dl>{inner}<div class="acoes" style="margin-top:12px"><button class="btn">Usar {h["n"]}</button></div></section>'''
    return f'<main><h1>Hosts</h1><p class="mut" style="margin:6px 0 18px">Cada host com a mesma pilha: entrada, apps e dados.</p><div class="cmp">{cols}</div></main>'
def incidente():
    cb = APP['cutebook']
    return f'''<main><p class="mut" style="font-size:14px"><a href="#frota">Frota</a> / vps-b / <a href="#app">cutebook</a> / incidente</p>
<h1 style="display:flex;gap:14px;align-items:center;flex-wrap:wrap">cutebook caiu {pill("err","Falhou")}</h1><p style="margin:6px 0 4px;font-size:17px;max-width:70ch">Onde a corrente quebrou: a rota e o banco estão bem; a unidade não sobe. Começou 4 min após o deploy v0.9.3 (14:02).</p>
<div class="map" style="margin-top:14px"><div class="mhead"><span>Entrada · Caddy</span><span></span><span>App · systemd</span><span></span><span>Dados · Postgres</span></div>{mrow(cb)}</div>
<div class="dois" style="margin-top:24px"><section class="cam err" style="margin:0"><h2>No elo quebrado <small>unidade</small></h2><dl class="kv"><dt>Saída</dt><dd>101 (panic)</dd><dt>Reinícios</dt><dd>4, depois failed</dd><dt>Release</dt><dd>v0.9.3 (13:58)</dd></dl><div style="margin-top:10px">{logbox(6)}</div></section>
<div><section class="cam" style="margin:0 0 16px"><h2>Quem mexeu <small>auditoria #4819 a #4821</small></h2>{"".join(f'<div class="rl"><span><span class="mono mut">{h}</span> {esc(ac)} · {esc(t)}</span></div>' for i,h,w,ac,t,o in AUDIT[:3])}</section>
<section class="cam" style="margin:0"><h2>Agir</h2><div class="acoes"><button class="btn pri">Voltar para v0.9.2</button><button class="btn">Reiniciar</button><a class="btn" href="#app">Ver ambiente</a></div><p class="mut" style="margin-top:10px;font-size:13px">Banco cutebook íntegro: 312 MB, backup hoje 03:00.</p></section></div></div></main>'''
body = ''.join(f'<div class="screen" data-screen="{k}">{f()}</div>' for k, f in [('frota', frota), ('app', app), ('hosts', hosts), ('incidente', incidente)])
import os; os.makedirs('../conceito-4', exist_ok=True)
open('../conceito-4/index.html', 'w').write(page(4, 'Conceito 4 · Mapa por host', CSS, body))
