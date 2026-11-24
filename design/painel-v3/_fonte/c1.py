from lib import *
CSS = LOGCSS + """
main *{min-width:0}.logbox{max-width:100%}main{width:100%;max-width:1100px;margin:0 auto;padding:28px 40px 56px}
h1{font-family:var(--titulo);font-weight:400;font-size:34px;letter-spacing:.02em;line-height:1.15}
h2.faixa{font-family:var(--titulo);font-weight:400;font-size:20px;letter-spacing:.1em;text-transform:uppercase;display:flex;align-items:baseline;gap:12px;border-top:3px solid var(--ink);padding-top:10px;margin:34px 0 14px}
h2.faixa .n{font-family:var(--corpo);font-size:14px;letter-spacing:0;color:var(--muted);text-transform:none}
h2.faixa.a{border-color:var(--err)}h2.faixa.b{border-color:var(--terracota)}
.resumo{font-size:19px;margin:8px 0 6px;max-width:60ch}.resumo b{font-weight:700}
.alvo{border:2px solid var(--err);border-radius:14px;padding:20px 22px;display:grid;grid-template-columns:1fr auto;gap:8px 28px;background:var(--surf)}
.alvo h3{font-family:var(--titulo);font-weight:400;font-size:28px;display:flex;gap:14px;align-items:center;flex-wrap:wrap}
.alvo p{max-width:62ch}.alvo .fatos{display:flex;gap:26px;flex-wrap:wrap;margin:10px 0 2px;font-size:14px;color:var(--muted)}.alvo .fatos b{display:block;color:var(--ink);font-size:16px}
.alvo .acoes{display:flex;flex-direction:column;gap:8px;justify-content:center}
.mov,.lin{display:grid;grid-template-columns:150px 130px 1fr auto;gap:6px 18px;align-items:center;padding:13px 0;border-bottom:1px solid var(--line)}
.mov .nome,.lin .nome{font-weight:700;font-size:17px;text-decoration:none}
.mov .nome:hover,.lin .nome:hover{text-decoration:underline}
.mov .quando,.lin .quando{color:var(--muted);font-size:14px;text-align:right}
.lin{grid-template-columns:150px 130px 130px 1fr 130px;padding:10px 0}
.lin .gv{display:flex;gap:10px;align-items:center;font-size:13px;color:var(--muted)}
.lin .gv b{color:var(--ink)}
.calmo{border-top:1px solid var(--line)}
details.calmo>summary{cursor:pointer;min-height:44px;display:flex;align-items:center;font-weight:600;list-style:none}
details.calmo>summary::before{content:"+";font-family:var(--mono);width:22px}details[open]>summary::before{content:"−"}
.tri{display:grid;grid-template-columns:repeat(3,1fr);gap:0;border-top:2px solid var(--ink);margin-top:28px}
.tri div{padding:14px 18px 0 0}.tri dt{font-size:12px;letter-spacing:.1em;text-transform:uppercase;color:var(--muted)}.tri dd{font-family:var(--titulo);font-size:22px}
.tri small{display:block;font-family:var(--corpo);font-size:13px;color:var(--muted)}
.mig{font-size:14px;color:var(--muted);margin-bottom:10px}.mig a{color:var(--ink)}
.sit{border-left:6px solid var(--err);padding:4px 0 4px 16px;margin:14px 0 6px;font-size:18px;max-width:64ch}
.abas{display:flex;gap:0;border-bottom:2px solid var(--ink);margin:18px 0 22px}
.abas button{background:none;border:0;padding:12px 22px 12px 0;margin-right:22px;font-family:var(--titulo);font-size:20px;letter-spacing:.06em;text-transform:uppercase;color:var(--muted);border-bottom:5px solid transparent;margin-bottom:-2px;min-height:48px}
.abas button small{display:block;font-family:var(--corpo);font-size:12.5px;letter-spacing:0;text-transform:none}
.abas button[aria-current]{color:var(--ink);border-bottom-color:var(--terracota)}
.dois{display:grid;grid-template-columns:1.2fr 1fr;gap:34px}
.bl{border-top:1px solid var(--line);padding:14px 0}.bl h3{font-size:12px;letter-spacing:.1em;text-transform:uppercase;color:var(--muted);font-weight:700;margin-bottom:8px;display:flex;justify-content:space-between}
.bl dl{display:grid;grid-template-columns:150px 1fr;gap:6px 12px}.bl dt{color:var(--muted)}
.tl{list-style:none}.tl li{display:grid;grid-template-columns:52px 14px 1fr;gap:10px;padding:7px 0;font-size:14.5px}.tl .h{font-family:var(--mono);font-size:13px;color:var(--muted)}
.tl .p{width:10px;height:10px;border-radius:50%;background:var(--ink);margin-top:6px}.tl .err .p{background:var(--err);border-radius:0;transform:rotate(45deg)}
.row3{display:grid;grid-template-columns:repeat(3,1fr);gap:22px}.chartbox{border-top:1px solid var(--line);padding-top:10px}.chartbox .v{font-family:var(--titulo);font-size:26px}
.rl{display:flex;justify-content:space-between;gap:12px;padding:9px 0;border-bottom:1px solid var(--line);flex-wrap:wrap}
.hostc{border-top:3px solid var(--ink);padding:14px 0 18px;display:grid;grid-template-columns:200px 1fr;gap:6px 30px}.hostc.p{border-color:var(--terracota)}
.hostc h2{font-family:var(--titulo);font-weight:400;font-size:26px}
.steps{counter-reset:s;list-style:none;margin:10px 0}.steps li{counter-increment:s;display:grid;grid-template-columns:44px 1fr;gap:12px;padding:12px 0;border-bottom:1px solid var(--line)}
.steps li::before{content:counter(s);font-family:var(--titulo);font-size:30px;line-height:1;color:var(--brand-ink)}
.steps b{display:block}
@media(max-width:720px){
main{padding:16px 16px 28px}h1{font-size:26px}.resumo{font-size:17px}
.alvo{grid-template-columns:1fr;padding:16px}.alvo h3{font-size:24px}.alvo .acoes{flex-direction:row;flex-wrap:wrap}
.mov,.lin{grid-template-columns:1fr auto;padding:12px 0}.lin .gv,.mov .quando,.lin .quando{grid-column:1/-1;text-align:left}
.tri{grid-template-columns:1fr 1fr}.dois,.row3,.hostc{grid-template-columns:1fr;gap:12px}
.abas{display:grid;grid-template-columns:repeat(3,1fr)}.abas button{font-size:16px;padding:10px 0;margin-right:0}.abas button small{display:none}
.bl dl{grid-template-columns:110px 1fr}
}
"""
def lin(a):
    return (f'<div class="lin"><a class="nome" href="#app">{a["n"]}</a>{pill(a["st"],a["stl"])}<span class="mono">{a["rel"]}</span>'
            f'<span class="gv">{spark(a["mem_s"],80,22,a["lim"])}<b>{a["mem"]} MB</b> de {a["lim"]}</span><span class="quando">{a["since"]}</span></div>')
def frota():
    cb, rl, asr = APP['cutebook'], APP['relay'], APP['assessor']
    return f'''<main><h1>Frota</h1>
<p class="resumo"><b>1 app caiu</b>, 1 está em deploy e 1 pede atenção. As outras 2 estão de pé e 1 está parada de propósito.</p>
<h2 class="faixa a">Precisa de você <span class="n">1</span></h2>
<article class="alvo"><div><h3><a href="#incidente" style="text-decoration:none">cutebook</a>{pill('err','Falhou')}</h3>
<p class="sit" style="border:0;padding:0;margin:8px 0 0;font-size:16px">{cb["alert"]} Domínio <span class="mono">{cb["dom"]}</span> sem resposta.</p>
<div class="fatos"><span>Caiu<b>14:02 (há 8 min)</b></span><span>Release<b>v0.9.3 (deploy 13:58)</b></span><span>Reinícios<b>4</b></span><span>Banco<b>cutebook · 312 MB · ok</b></span></div></div>
<div class="acoes"><a class="btn pri" href="#incidente">Ver o que houve</a><button class="btn">Voltar para v0.9.2</button><button class="btn">Reiniciar</button></div></article>
<h2 class="faixa b">Em movimento <span class="n">1</span></h2>
<div class="mov"><a class="nome" href="#app">relay</a>{pill('wait','Reiniciando')}<span>Deploy v1.2.0 azul/verde: instância 2 de 2 aguardando a saúde.</span><span class="quando">há 2 min</span></div>
<h2 class="faixa b">Atenção <span class="n">1</span></h2>
<div class="mov"><a class="nome" href="#app">assessor</a>{pill('warn','Ativa')}<span>Memória em 83% do limite: 212 de 256 MB, subindo desde ontem 22:10.</span><span class="quando">sem ação urgente</span></div>
<h2 class="faixa">Tudo certo <span class="n">3</span></h2>
<div class="calmo">{lin(APP['notebook'])}{lin(APP['ledger'])}</div>
<dl class="tri"><div><dt>Host vps-b</dt><dd>RAM 61%<small>612 MB de 1 GB · disco 21%</small></dd></div><div><dt>Cadeia de auditoria</dt><dd>íntegra<small>#4821 · verificada 14:00</small></dd></div><div><dt>Serviços</dt><dd>Caddy e Postgres de pé<small>daemon 28 MB de 64 MB</small></dd></div></dl>
</main>'''
def app():
    a = APP['cutebook']
    kv = lambda rows: ''.join(f'<dt>{k}</dt><dd>{v}</dd>' for k, v in rows)
    ev = ''.join(f'<li class="{t}"><span class="h">{h}</span><span class="p"></span><span>{esc(x)}</span></li>' for h, t, x in EVENTS)
    return f'''<main><p class="mig"><a href="#frota">Frota</a> / cutebook</p>
<h1 style="display:flex;gap:14px;align-items:center;flex-wrap:wrap">cutebook {pill('err','Falhou')}</h1>
<p class="sit">Caiu às 14:02 com código 101 e reiniciou 4 vezes. <a href="#incidente">Ver o que houve</a></p>
<div class="acoes" style="display:flex;gap:10px;flex-wrap:wrap"><button class="btn pri">Reiniciar</button><button class="btn">Voltar para v0.9.2</button><button class="btn">Parar</button></div>
<div data-tabset><div class="abas" role="tablist" aria-label="Seções de cutebook">
<button data-tabbtn="agora" aria-current="page">Agora<small>visão, logs, saúde, eventos</small></button>
<button data-tabbtn="mudar">Mudar<small>releases, ambiente, domínio, config</small></button>
<button data-tabbtn="dados">Dados<small>banco, métricas</small></button></div>
<div data-tab="agora"><div class="dois"><div>
<div class="bl"><h3>Últimos logs <a href="#">abrir ao vivo</a></h3>{logbox(5)}</div>
<div class="bl"><h3>Linha do tempo <a href="#">todos os eventos</a></h3><ul class="tl">{ev}</ul></div></div>
<div><div class="bl"><h3>Estado</h3><dl>{kv([("Última saída","101 (panic)"),("Reinícios","4 desde 14:02"),("Release","v0.9.3 · 13:58"),("Instâncias","0 de 1"),("Porta","3120"),("Memória","— (limite 256 MB)")])}</dl></div>
<div class="bl"><h3>Saúde 24 h</h3>{health(a["mark"],300,18)}<p class="mut" style="font-size:13px;margin-top:6px">95,8% em 24 h · fora do ar desde 14:02</p></div></div></div></div>
<div data-tab="mudar" hidden><div class="dois"><div>
<div class="bl"><h3>Releases <a href="#">enviar pelo CLI</a></h3>{"".join(f'<div class="rl"><span><b class="mono">{v}</b> {esc(d)}</span><button class="btn" style="min-height:36px">{"Atual" if c else "Voltar para esta"}</button></div>' for v,d,c in RELEASES)}</div>
<div class="bl"><h3>Ambiente <a href="#">editar</a></h3>{"".join(f'<div class="rl"><span class="mono">{k}</span><span>{esc(v)} <span class="mut">{esc(n)}</span></span></div>' for k,v,n in ENV)}</div></div>
<div><div class="bl"><h3>Domínio</h3><p class="mono">cutebook.example.com</p><p class="mut" style="font-size:13px">Cabeçalhos de resposta: {len(HEADERS)} regras</p></div>
<div class="bl"><h3>Deploy</h3><p>Estratégia: reinício <span class="mut">(azul/verde indisponível: sem URL de saúde)</span></p></div>
<div class="bl"><h3>Config declarativa</h3><p class="mut">Sem divergência com o arquivo.</p></div></div></div></div>
<div data-tab="dados" hidden><div class="row3"><div class="chartbox"><h3 class="mut" style="font-size:12px;letter-spacing:.1em">MEMÓRIA 24 H</h3><div class="v">— <small class="mut" style="font-size:13px;font-family:var(--corpo)">limite 256 MB</small></div>{spark(a["mem_s"],300,60,256)}</div>
<div class="chartbox"><h3 class="mut" style="font-size:12px;letter-spacing:.1em">CPU 24 H</h3><div class="v">0%</div>{spark(a["cpu_s"],300,60)}</div>
<div class="chartbox"><h3 class="mut" style="font-size:12px;letter-spacing:.1em">BANCO</h3><div class="v">312 MB</div><p class="mut" style="font-size:13px">último backup hoje 03:00 · retenção 14 dias</p><button class="btn" style="margin-top:8px">Fazer backup agora</button></div></div></div></div></main>'''
def hosts():
    out = ''
    for h in HOSTS:
        p = ' p' if h['n'] == 'vps-b' else ''
        out += f'''<section class="hostc{p}"><div><h2>{h["n"]}</h2><p class="mut">{h["sub"]}</p><p style="margin-top:8px">{pill("ok","Alcançável")}</p></div>
<div><p class="resumo" style="margin:0 0 10px;font-size:17px">{"<b>1 app caiu</b> e 1 está em deploy." if h["here"] else "Tudo certo: 2 apps ativas. Postgres parado (nenhuma app usa)."}</p>
<div class="tri" style="margin:0;border:0"><div><dt>RAM</dt><dd>{h["ram"][2]}%<small>{h["ram"][0]} de {h["ram"][1]}</small></dd></div><div><dt>Disco</dt><dd>{h["disco"][2]}%<small>{h["disco"][0]} de {h["disco"][1]}</small></dd></div><div><dt>Apps</dt><dd>{h["run"]} de {h["apps"]}<small>ativas</small></dd></div></div>
<p class="mut" style="font-size:13px;margin-top:8px">{h["ver"]} · no ar há {h["up"]} · Caddy {h["caddy"] if h["caddy"]!="ok" else "de pé"} · Postgres {"de pé" if h["pg"]=="ok" else "parado"}</p>
{"" if h["here"] else '<button class="btn" style="margin-top:10px">Usar este host</button>'}</div></section>'''
    return f'<main><h1>Hosts <span class="mut" style="font-size:15px;font-family:var(--corpo)">2</span></h1><p class="resumo">vps-b pede atenção; tupa está tranquilo.</p>{out}</main>'
def incidente():
    return f'''<main><p class="mig"><a href="#frota">Frota</a> / <a href="#app">cutebook</a> / incidente</p>
<h1 style="display:flex;gap:14px;flex-wrap:wrap;align-items:center">cutebook caiu {pill("err","Falhou")}</h1>
<p class="sit">Fora do ar desde 14:02, há 8 minutos. O banco está de pé; a app não consegue entrar nele.</p>
<div class="dois"><div><h2 class="faixa a" style="margin-top:14px">O que houve</h2>
<ol class="steps"><li><span><b>13:58 · deploy v0.9.3</b>Sem URL de saúde: o azul/verde caiu para reinício, com janela curta sem resposta.</span></li>
<li><span><b>14:02 · primeira falha</b>Saída 101: panic em db.rs:88, o pool do Postgres expirou.</span></li>
<li><span><b>14:02 a 14:06 · 4 reinícios</b>Cada tentativa falha em autenticar no banco: senha recusada para o usuário cutebook.</span></li>
<li><span><b>14:06 · systemd parou de tentar</b>Estado final <i>failed</i>; o domínio responde 502.</span></li></ol>
<h2 class="faixa" style="margin-top:20px">Logs</h2>{logbox(6)}</div>
<div><h2 class="faixa b" style="margin-top:14px">O que fazer</h2>
<div style="display:flex;flex-direction:column;gap:10px"><button class="btn pri">Voltar para v0.9.2</button><p class="mut" style="font-size:14px">A v0.9.2 rodou ontem 18:12 até 13:58 sem falha.</p>
<button class="btn">Reiniciar</button><a class="btn" href="#app">Conferir ambiente: DATABASE_URL</a></div>
<h2 class="faixa" style="margin-top:26px">Quem mexeu</h2><ul class="tl">{"".join(f'<li><span class="h">{h}</span><span class="p"></span><span>{esc(ac)} · {esc(t)}<br><span class="mut">{esc(w)}</span></span></li>' for i,h,w,ac,t,o in AUDIT[:3])}</ul>
<h2 class="faixa" style="margin-top:26px">Impacto</h2><p>1 domínio fora · banco cutebook íntegro · demais apps sem efeito.</p></div></div></main>'''
body = ''.join(f'<div class="screen" data-screen="{k}">{f()}</div>' for k, f in [('frota', frota), ('app', app), ('hosts', hosts), ('incidente', incidente)])
import os; os.makedirs('../conceito-1', exist_ok=True)
open('../conceito-1/index.html', 'w').write(page(1, 'Conceito 1 · Triagem', CSS, body))
