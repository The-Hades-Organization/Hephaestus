from lib import *
CSS = LOGCSS + """
body{font-size:13.5px}
main{width:100%;max-width:1440px;margin:0 auto;padding:10px 24px 40px}main *{min-width:0}
.cmd{display:flex;gap:10px;align-items:center;border:2px solid var(--ink);border-radius:8px;padding:0 12px;min-height:44px;background:var(--bg);font-family:var(--mono)}
.cmd kbd{font-family:var(--mono);font-size:12px;border:1px solid var(--line2);border-bottom-width:2px;border-radius:4px;padding:1px 6px;background:var(--surf)}
.cmd input{flex:1;border:0;background:transparent;font:inherit;color:inherit;min-height:40px;outline:0}.cmd:focus-within{outline:3px solid var(--brand-ink);outline-offset:2px}
.atalhos{display:flex;gap:14px;flex-wrap:wrap;color:var(--muted);font-size:12.5px;margin:6px 2px 10px}
.crise{border:2px solid var(--err);background:var(--surf);border-radius:8px;padding:10px 14px;margin:10px 0;display:flex;gap:14px;align-items:center;flex-wrap:wrap;box-shadow:inset 8px 0 0 var(--err)}
.crise b{font-family:var(--titulo);font-weight:400;font-size:20px}
.split{display:grid;grid-template-columns:minmax(0,1fr) 420px;gap:14px;align-items:start}
table.m{width:100%;border-collapse:collapse;font-size:13px}
.m th{position:sticky;top:0;background:var(--bg);font-family:var(--mono);font-size:11px;letter-spacing:.06em;text-transform:uppercase;color:var(--muted);text-align:left;padding:6px 8px;border-bottom:2px solid var(--ink);white-space:nowrap}
.m td{padding:0 8px;height:34px;border-bottom:1px solid var(--line);white-space:nowrap}.m td.n{text-align:right;font-family:var(--mono)}
.m tr[tabindex]:hover,.m tr.sel{background:var(--surf)}.m tr.sel td:first-child{box-shadow:inset 5px 0 0 var(--terracota)}.m tr.err td:first-child b{color:var(--err)}
.m .pill{height:22px;font-size:12px;padding:0 9px}
.tw{overflow:auto;border:1px solid var(--line2);border-radius:8px}
.gav{border:2px solid var(--ink);border-radius:8px;background:var(--bg);overflow:hidden}
.gav>header{display:flex;justify-content:space-between;align-items:center;gap:8px;padding:10px 12px;background:var(--surf);border-bottom:1px solid var(--line2)}.gav>header b{font-family:var(--titulo);font-weight:400;font-size:20px}
.abas{display:flex;gap:0;border-bottom:1px solid var(--line2);overflow:auto}.abas button{background:none;border:0;padding:8px 12px;font-weight:600;white-space:nowrap;border-bottom:3px solid transparent;min-height:40px}.abas [aria-current]{border-bottom-color:var(--terracota)}
.pane{padding:10px 12px}
.kv{display:grid;grid-template-columns:110px 1fr;gap:4px 12px}.kv dt{color:var(--muted)}
.rl{display:flex;justify-content:space-between;gap:10px;padding:5px 0;border-bottom:1px solid var(--line);flex-wrap:wrap}
.acoes{display:flex;gap:8px;flex-wrap:wrap}.btn{min-height:36px;padding:0 14px}
h1{font-family:var(--titulo);font-weight:400;font-size:24px;margin:10px 0 6px}
.mono2{font-family:var(--mono);font-size:12.5px}
.cols2{display:grid;grid-template-columns:1fr 1fr;gap:14px}
@media(max-width:720px){
main{padding:8px 12px 80px}.split{grid-template-columns:1fr}.cols2{grid-template-columns:1fr}.atalhos{display:none}.cmd kbd{display:none}.m td.hid,.m th.hid{display:none}
}
"""
def linha(a, sel=False):
    return (f'<tr tabindex="0" class="{"err " if a["st"]=="err" else ""}{"sel" if sel else ""}" data-linha="{a["n"]}"><td><b>{a["n"]}</b></td><td>{pill(a["st"],a["stl"])}</td><td class="mono hid">{a["rel"]}</td><td class="n hid">{a["inst"]}</td>'
            f'<td class="n">{a["mem"]}/{a["lim"]}</td><td class="n hid">{a["cpu"]}%</td><td class="hid">{spark(a["mem_s"],70,16,a["lim"])}</td><td class="hid">{health(a["mark"],72,12)}</td><td class="mono hid">:{a["port"]}</td><td class="hid">{a["dom"]}</td><td class="hid">{a["db"]} {a["dbsz"]}</td><td class="hid mut">{a["since"]}</td></tr>')
def tabela(apps, sel='cutebook'):
    th = ''.join(f'<th class="{c}">{t}</th>' for t, c in [('App',''),('Estado',''),('Release','hid'),('Inst','hid'),('Mem MB',''),('CPU','hid'),('Mem 24h','hid'),('Health 24h','hid'),('Porta','hid'),('Domínio','hid'),('Banco','hid'),('Desde','hid')])
    return f'<div class="tw"><table class="m"><thead><tr>{th}</tr></thead><tbody>{"".join(linha(a, a["n"]==sel) for a in apps)}</tbody></table></div>'
def gaveta(a):
    ab = ['Resumo', 'Logs', 'Env', 'Releases', 'Domínio', 'Banco', 'Auditoria']
    btns = ''.join(f'<button data-tabbtn="{t}" {"aria-current=page" if i==0 else ""}>{t}</button>' for i, t in enumerate(ab))
    return f'''<aside class="gav" data-tabset><header><b>{a["n"]}</b>{pill(a["st"],a["stl"])}</header><div class="abas" role="tablist">{btns}</div>
<div class="pane" data-tab="Resumo"><dl class="kv"><dt>Release</dt><dd>{a["rel"]} · {a["relw"]}</dd><dt>Instâncias</dt><dd>{a["inst"]} · porta {a["port"]}</dd><dt>Saída</dt><dd>{a["exit"]} · {a["restarts"]} reinícios</dd><dt>Domínio</dt><dd class="mono2">{a["dom"]}</dd><dt>Banco</dt><dd>{a["db"]} {a["dbsz"]}</dd></dl><div style="margin:10px 0">{spark(a["mem_s"],380,46,a["lim"])}</div><div class="acoes"><button class="btn pri">Reiniciar</button><button class="btn">Voltar v0.9.2</button><button class="btn">Parar</button></div></div>
<div class="pane" data-tab="Logs" hidden>{logbox(6)}</div>
<div class="pane" data-tab="Env" hidden>{"".join(f'<div class="rl"><span class="mono2">{k}</span><span>{esc(v)}</span></div>' for k,v,n in ENV)}</div>
<div class="pane" data-tab="Releases" hidden>{"".join(f'<div class="rl"><b class="mono2">{v}</b><span class="mut">{esc(d)}</span></div>' for v,d,c in RELEASES)}</div>
<div class="pane" data-tab="Domínio" hidden><div class="rl"><span class="mono2">{a["dom"]}</span><span>{pill("err","502")}</span></div>{"".join(f'<div class="rl"><span class="mono2 mut">{esc(h)}</span></div>' for d,h in HEADERS)}</div>
<div class="pane" data-tab="Banco" hidden><dl class="kv"><dt>Banco</dt><dd>cutebook · 312 MB</dd><dt>Backup</dt><dd>hoje 03:00 · 14 dias</dd></dl><div class="acoes" style="margin-top:8px"><button class="btn">Backup agora</button><button class="btn danger">Restaurar…</button></div></div>
<div class="pane" data-tab="Auditoria" hidden>{"".join(f'<div class="rl"><span class="mono2">{h} {esc(ac)}</span><span class="mut">{esc(t)}</span></div>' for i,h,w,ac,t,o in AUDIT[:3])}</div></aside>'''
def barra(ph='filtrar apps, hosts, eventos…'):
    return f'<div class="cmd"><kbd>/</kbd><input aria-label="Filtro e comandos" placeholder="{ph}" value=""><kbd>Ctrl K</kbd></div><div class="atalhos"><span><kbd>/</kbd> filtrar</span><span><kbd>j</kbd>/<kbd>k</kbd> linha</span><span><kbd>Enter</kbd> abrir gaveta</span><span><kbd>r</kbd> reiniciar</span><span><kbd>d</kbd> deploy</span><span><kbd>g</kbd> <kbd>h</kbd> hosts</span></div>'
ORD = ["cutebook","relay","assessor","notebook","ledger"]
def frota():
    ap = [APP[n] for n in ORD]
    return f'<main><h1>Frota</h1>{barra()}<div class="split">{tabela(ap)}{gaveta(APP["cutebook"])}</div></main>'
def app():
    a = APP['cutebook']
    return f'''<main><p class="mut"><a href="#frota">Frota</a> / vps-b / cutebook</p><h1>cutebook</h1>{barra("ação em cutebook: deploy, reiniciar, env…")}
<div class="split"><div class="cols2"><section class="gav"><header><b>Instâncias</b></header><div class="pane"><div class="tw"><table class="m"><thead><tr><th>#</th><th>Porta</th><th>Estado</th><th>Reinícios</th></tr></thead><tbody><tr><td>1</td><td class="mono">3120</td><td>{pill("err","Falhou")}</td><td class="n">4</td></tr></tbody></table></div>{logbox(4)}</div></section>
<section class="gav"><header><b>Medidas 24 h</b></header><div class="pane">{spark(a["mem_s"],300,46,256)}{spark(a["cpu_s"],300,46)}{health(a["mark"],300,14)}</div></section></div>{gaveta(a)}</div></main>'''
def hosts():
    rows = ''.join(f'<tr tabindex="0" class="{"err" if h["here"] else ""}"><td><b>{h["n"]}</b></td><td class="hid">{h["sub"]}</td><td class="n">{h["ram"][0]}/{h["ram"][1]}</td><td class="n hid">{h["disco"][0]}/{h["disco"][1]}</td><td class="n hid">{h["cpu"]}</td><td class="n hid">{h["up"]}</td><td class="hid">{h["ver"]}</td><td>{pill("ok","Caddy")}</td><td>{pill("ok","Postgres") if h["pg"]=="ok" else pill("off","Postgres parado")}</td><td class="n">{h["run"]}/{h["apps"]}</td></tr>' for h in HOSTS)
    th = ''.join(f'<th class="{c}">{t}</th>' for t, c in [('Host',''),('Hardware','hid'),('RAM',''),('Disco','hid'),('CPU','hid'),('No ar','hid'),('Versão','hid'),('Caddy',''),('Postgres',''),('Apps','')])
    return f'<main><h1>Hosts</h1>{barra("comparar hosts…")}<div class="tw"><table class="m"><thead><tr>{th}</tr></thead><tbody>{rows}</tbody></table></div></main>'
def incidente():
    ap = [APP['cutebook']]
    return f'''<main><p class="mut"><a href="#frota">Frota</a> / vps-b / incidente</p><div class="crise" role="alert"><b>CRISE · cutebook falhou 14:02</b><span>4 reinícios, saída 101 · deploy v0.9.3 às 13:58 · 4 min até cair</span><span class="acoes" style="margin-left:auto"><button class="btn pri">Voltar v0.9.2</button><button class="btn">Reiniciar</button></span></div>
<div class="split"><div><div class="tw"><table class="m"><thead><tr><th>Hora</th><th>Fonte</th><th>Evento</th></tr></thead><tbody>{"".join(f'<tr><td class="mono">{h}</td><td>{esc(w)}</td><td>{esc(t)}</td></tr>' for i,h,w,ac,t,o in AUDIT)}</tbody></table></div><div style="margin-top:10px">{logbox(6)}</div></div>{gaveta(APP["cutebook"])}</div></main>'''
body = ''.join(f'<div class="screen" data-screen="{k}">{f()}</div>' for k, f in [('frota', frota), ('app', app), ('hosts', hosts), ('incidente', incidente)])
import os; os.makedirs('../conceito-5', exist_ok=True)
open('../conceito-5/index.html', 'w').write(page(5, 'Conceito 5 · Console denso', CSS, body))
