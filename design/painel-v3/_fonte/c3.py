from lib import *
CSS = LOGCSS + """
main{width:100%;max-width:1240px;margin:0 auto;padding:26px 40px 56px}main *{min-width:0}
h1{font-family:var(--titulo);font-weight:400;font-size:34px;line-height:1.1}
.lead{font-size:18px;margin:8px 0 22px}.lead b{font-weight:700}
.tarefas{list-style:none;border-top:3px solid var(--ink);counter-reset:t}
.tarefas>li{counter-increment:t;display:grid;grid-template-columns:70px 280px 1fr;gap:6px 24px;padding:20px 0;border-bottom:1px solid var(--line);align-items:start}
.tarefas>li::before{content:counter(t,decimal-leading-zero);font-family:var(--titulo);font-size:40px;line-height:1;color:var(--brand-ink)}
.tarefas h2{font-family:var(--titulo);font-weight:400;font-size:26px;line-height:1.15}.tarefas h2 small{display:block;font-family:var(--corpo);font-size:14px;color:var(--muted);margin-top:3px}
.resp{display:flex;gap:10px;flex-wrap:wrap;align-items:center}
.chip{display:inline-flex;align-items:center;gap:8px;min-height:44px;padding:0 6px 0 16px;border-radius:999px;border:2px solid var(--line2);text-decoration:none;font-weight:700;background:var(--bg)}
.chip .pill{height:26px}.chip.err{border-color:var(--err)}
.chip small{font-weight:400;color:var(--muted);padding-right:10px}
.form{display:flex;gap:10px;flex-wrap:wrap;align-items:center}
.sel{min-height:44px;border:2px solid var(--ink);border-radius:999px;padding:0 16px;background:var(--bg);color:var(--ink);font-weight:600}
.frase{font-size:16px;margin-bottom:8px;max-width:60ch}.frase.err{border-left:5px solid var(--err);padding-left:12px}
.layout{display:grid;grid-template-columns:230px 1fr;gap:44px;margin-top:20px}
.rail{position:sticky;top:12px;align-self:start;border-top:3px solid var(--ink)}
.rail button{display:block;width:100%;text-align:left;background:none;border:0;border-bottom:1px solid var(--line);padding:12px 0 12px 14px;font-family:var(--titulo);font-size:21px;min-height:56px;border-left:6px solid transparent;margin-left:-6px;color:var(--muted)}
.rail button small{display:block;font-family:var(--corpo);font-size:12.5px;color:var(--muted)}.rail [aria-current]{color:var(--ink);border-left-color:var(--terracota)}
.sec{border-top:1px solid var(--line);padding:14px 0 18px}.sec:first-child{border-top:0;padding-top:0}.sec h3{font-family:var(--titulo);font-weight:400;font-size:21px;margin-bottom:8px}
.acoes{display:flex;gap:10px;flex-wrap:wrap;margin:10px 0}
.rl{display:flex;justify-content:space-between;gap:12px;padding:9px 0;border-bottom:1px solid var(--line);align-items:center;flex-wrap:wrap}
.kv{display:grid;grid-template-columns:150px 1fr;gap:6px 14px}.kv dt{color:var(--muted)}
.row2{display:grid;grid-template-columns:1fr 1fr;gap:30px}.ch .v{font-family:var(--titulo);font-size:24px}
table.mx{width:100%;border-collapse:collapse;margin-top:14px}.mx th,.mx td{text-align:left;padding:11px 14px 11px 0;border-bottom:1px solid var(--line);vertical-align:top}.mx thead th{font-family:var(--titulo);font-weight:400;font-size:24px;border-bottom:3px solid var(--ink)}
.mx tbody th{font-weight:600;color:var(--muted);width:200px;font-size:14px}.mx .dif{background:linear-gradient(90deg,var(--surf),transparent)}
.pas{list-style:none;counter-reset:p;border-top:3px solid var(--ink);margin-top:16px}.pas li{counter-increment:p;display:grid;grid-template-columns:56px 1fr auto;gap:6px 20px;padding:18px 0;border-bottom:1px solid var(--line);align-items:center}
.pas li::before{content:counter(p);font-family:var(--titulo);font-size:38px;color:var(--brand-ink)}.pas li.feito::before{content:"✓";color:var(--ok-ink)}
.pas b{font-size:17px}.pas p{color:var(--muted);font-size:14px}
@media(max-width:720px){
main{padding:14px 16px 28px}h1{font-size:26px}.lead{font-size:16px}
.tarefas>li{grid-template-columns:42px 1fr;gap:4px 12px;padding:16px 0}.tarefas>li::before{font-size:30px}.tarefas>li>:last-child{grid-column:1/-1}.tarefas h2{font-size:22px}
.layout{grid-template-columns:1fr;gap:14px}.rail{position:static;display:flex;overflow:auto;border-top:0;border-bottom:2px solid var(--ink);gap:4px}
.rail button{width:auto;white-space:nowrap;border:0;border-bottom:5px solid transparent;margin:0;padding:8px 12px;font-size:17px;min-height:48px}.rail button small{display:none}.rail [aria-current]{border-bottom-color:var(--terracota)}
.row2{grid-template-columns:1fr}.kv{grid-template-columns:110px 1fr}.pas li{grid-template-columns:40px 1fr}.pas li>:last-child{grid-column:1/-1}.pas li::before{font-size:30px}
.mx tbody th{width:90px}.mx thead th{font-size:19px}
}
"""
def chips():
    o = ''
    for a in APPS:
        k = 'err' if a['st'] == 'err' else ''
        o += f'<a class="chip {k}" href="#app">{a["n"]} {pill(a["st"],a["stl"])}</a>'
    return o
def frota():
    return f'''<main><h1>O que você quer fazer?</h1>
<p class="lead"><b>cutebook caiu às 14:02.</b> <a href="#incidente">Recuperar agora</a>. As outras apps seguem de pé; relay está em deploy.</p>
<ol class="tarefas">
<li><h2>Saber se tudo está de pé<small>estado das 5 apps, agora</small></h2><div class="resp">{chips()}</div></li>
<li><h2>Publicar uma release<small>deploy azul/verde ou reinício</small></h2><div class="form"><select class="sel" aria-label="App"><option>relay</option><option>notebook</option></select><span class="mut">v1.2.0 em andamento · enviar pelo CLI ou MCP</span><a class="btn" href="#app">Acompanhar deploy</a></div></li>
<li><h2>Voltar uma versão<small>rollback com confirmação</small></h2><div class="resp"><a class="chip err" href="#incidente">cutebook <small>v0.9.3 → v0.9.2</small></a><a class="chip" href="#app">relay <small>v1.2.0 → v1.1.4</small></a><a class="chip" href="#app">notebook <small>v0.14.2 → v0.14.1</small></a></div></li>
<li><h2>Mudar uma variável de ambiente<small>valores nunca voltam à tela</small></h2><div class="form"><select class="sel" aria-label="App"><option>assessor</option></select><select class="sel" aria-label="Chave"><option>DATABASE_POOL</option><option>RUST_LOG</option></select><a class="btn" href="#app">Editar</a><span class="mut">última mudança hoje 11:20 · cli:alice</span></div></li>
<li><h2>Ver o banco<small>tamanho, backups, restore</small></h2><div class="resp"><a class="chip" href="#app">notebook <small>1,4 GB · backup 03:00</small></a><a class="chip" href="#app">cutebook <small>312 MB · backup 03:00</small></a><a class="chip" href="#app">assessor <small>88 MB · backup 03:00</small></a></div></li>
<li><h2>Comparar hosts<small>vps-b e tupa, lado a lado</small></h2><div class="resp"><a class="btn" href="#hosts">Abrir comparação</a><span class="mut">vps-b RAM 61% · tupa RAM 15%</span></div></li>
<li><h2>Ver quem mexeu em quê<small>auditoria encadeada por hash</small></h2><div class="resp"><span>Cadeia <b>íntegra</b>, #4821.</span><span class="mut">Última: app.state_changed, cutebook → failed, 14:02</span></div></li>
</ol></main>'''
def app():
    a = APP['cutebook']
    return f'''<main><p class="mut" style="font-size:14px"><a href="#frota">Frota</a> / cutebook</p>
<h1 style="display:flex;gap:14px;align-items:center;flex-wrap:wrap">cutebook {pill("err","Falhou")}</h1>
<div class="layout" data-tabset><nav class="rail" aria-label="Tarefas de cutebook" role="tablist">
<button data-tabbtn="operar" aria-current="page">Operar<small>iniciar, parar, logs, saúde</small></button>
<button data-tabbtn="publicar">Publicar<small>releases, estratégia de deploy</small></button>
<button data-tabbtn="configurar">Configurar<small>ambiente, domínio, escala</small></button>
<button data-tabbtn="dados">Cuidar dos dados<small>banco e backups</small></button>
<button data-tabbtn="entender">Entender<small>métricas, eventos, auditoria</small></button></nav>
<div>
<div data-tab="operar"><p class="frase err">Caiu às 14:02, saída 101, 4 reinícios. <a href="#incidente">Ver o que houve</a></p>
<div class="acoes"><button class="btn pri">Reiniciar</button><button class="btn">Voltar para v0.9.2</button><button class="btn">Parar</button></div>
<div class="sec"><h3>Logs</h3>{logbox(5)}</div><div class="sec"><h3>Saúde nas últimas 24 h</h3>{health(a["mark"],360,18)}<p class="mut" style="font-size:13px;margin-top:6px">95,8% · fora desde 14:02</p></div>
<div class="sec"><dl class="kv"><dt>Release</dt><dd>v0.9.3</dd><dt>Instâncias</dt><dd>0 de 1</dd><dt>Porta</dt><dd>3120</dd><dt>Domínio</dt><dd>cutebook.example.com</dd></dl></div></div>
<div data-tab="publicar" hidden><div class="sec"><h3>Releases</h3>{"".join(f'<div class="rl"><span><b class="mono">{v}</b> <span class="mut">{esc(d)}</span></span><button class="btn" style="min-height:38px">{"Atual" if c else "Voltar para esta"}</button></div>' for v,d,c in RELEASES)}</div>
<div class="sec"><h3>Como a release entra</h3><p>Reinício, com janela curta sem resposta. <span class="mut">Azul/verde pede URL de saúde (não definida).</span></p><div class="acoes"><button class="btn">Definir URL de saúde</button></div></div></div>
<div data-tab="configurar" hidden><div class="sec"><h3>Ambiente</h3>{"".join(f'<div class="rl"><span class="mono">{k}</span><span>{esc(v)} <span class="mut">{esc(n)}</span></span></div>' for k,v,n in ENV)}</div>
<div class="sec"><h3>Domínio e cabeçalhos</h3>{"".join(f'<div class="rl"><span class="mono">{esc(d)}</span><span class="mut">{esc(h)}</span></div>' for d,h in HEADERS)}</div>
<div class="sec"><h3>Escala</h3><div class="form"><input class="sel" value="1" aria-label="Instâncias" style="width:90px"><button class="btn">Aplicar</button></div></div></div>
<div data-tab="dados" hidden><div class="sec"><h3>Banco cutebook</h3><dl class="kv"><dt>Tamanho</dt><dd>312 MB</dd><dt>Último backup</dt><dd>hoje 03:00</dd><dt>Retenção</dt><dd>14 dias</dd></dl><div class="acoes"><button class="btn pri">Fazer backup agora</button><button class="btn danger">Restaurar…</button></div></div>
<div class="sec"><h3>Backups</h3>{"".join(f'<div class="rl"><span class="mono">{d}</span><span class="mut">{s}</span></div>' for d,s in [("hoje 03:00","312 MB"),("ontem 03:00","309 MB"),("22/11 03:00","305 MB")])}</div></div>
<div data-tab="entender" hidden><div class="row2"><div class="ch"><span class="mut">Memória 24 h</span><div class="v">— de 256 MB</div>{spark(a["mem_s"],300,56,256)}</div><div class="ch"><span class="mut">CPU 24 h</span><div class="v">0%</div>{spark(a["cpu_s"],300,56)}</div></div>
<div class="sec"><h3>Eventos</h3>{"".join(f'<div class="rl"><span><span class="mono mut">{h}</span> {esc(x)}</span></div>' for h,t,x in EVENTS[:4])}</div></div>
</div></div></main>'''
def hosts():
    z, t = HOSTS
    r = lambda k, a, b, d=False: f'<tr class="{"dif" if d else ""}"><th>{k}</th><td>{a}</td><td>{b}</td></tr>'
    return f'''<main><h1>Comparar hosts</h1><p class="lead">Mesmas linhas para os dois. Em destaque, onde diferem.</p>
<table class="mx"><thead><tr><th></th><th>vps-b</th><th>tupa</th></tr></thead><tbody>
{r("Alcance",pill("ok","Alcançável"),pill("ok","Alcançável")+" 38 ms")}{r("Máquina",z["sub"],t["sub"],True)}
{r("RAM",f'{z["ram"][0]} de {z["ram"][1]} (61%)',f'{t["ram"][0]} de {t["ram"][1]} (15%)',True)}{r("Disco",f'{z["disco"][0]} de {z["disco"][1]}',f'{t["disco"][0]} de {t["disco"][1]}')}
{r("CPU · carga",f'{z["cpu"]} · {z["carga"]}',f'{t["cpu"]} · {t["carga"]}')}{r("No ar há",z["up"],t["up"])}{r("Versão",z["ver"],t["ver"])}{r("Daemon",z["daemon"],t["daemon"])}
{r("Caddy",pill("ok","de pé"),pill("ok","de pé"))}{r("Postgres",pill("ok","de pé"),pill("off","parado"),True)}
{r("Apps","cutebook "+pill("err","Falhou")+"<br>relay "+pill("wait","Reiniciando")+"<br>assessor "+pill("warn","Ativa")+"<br>notebook "+pill("ok","Ativa")+"<br>ledger "+pill("off","Parada"),"vitrine "+pill("ok","Ativa")+"<br>agenda "+pill("ok","Ativa"),True)}
<tr><th>Ação</th><td><button class="btn">Usar vps-b</button></td><td><button class="btn">Usar tupa</button></td></tr></tbody></table></main>'''
def incidente():
    return f'''<main><p class="mut" style="font-size:14px"><a href="#frota">Frota</a> / <a href="#app">cutebook</a> / recuperar</p>
<h1 style="display:flex;gap:14px;align-items:center;flex-wrap:wrap">Recuperar cutebook {pill("err","Falhou")}</h1><p class="lead">Fora do ar desde 14:02. Siga na ordem; cada passo diz o que você ganha.</p>
<ol class="pas"><li class="feito"><div><b>Entender a causa</b><p>Saída 101: o pool do Postgres recusou a senha do usuário cutebook. Começou 4 min após o deploy v0.9.3.</p></div><a class="btn" href="#app">Ver logs</a></li>
<li><div><b>Voltar para a v0.9.2</b><p>Rodou ontem 18:12 até 13:58 sem falha. A volta é imediata e fica na auditoria.</p></div><button class="btn pri">Voltar para v0.9.2</button></li>
<li><div><b>Ou corrigir o ambiente e reiniciar</b><p>O banco cutebook está de pé, então a senha em DATABASE_URL pode ter girado. O valor não aparece; só dá para trocá-lo.</p></div><button class="btn">Abrir ambiente</button></li>
<li><div><b>Conferir que voltou</b><p>Domínio responde 200, health verde por 5 min, banco íntegro (312 MB).</p></div><span class="mut">aguardando</span></li></ol>
<div class="sec" style="margin-top:20px"><h3>Últimos logs</h3>{logbox(6)}</div></main>'''
body = ''.join(f'<div class="screen" data-screen="{k}">{f()}</div>' for k, f in [('frota', frota), ('app', app), ('hosts', hosts), ('incidente', incidente)])
import os; os.makedirs('../conceito-3', exist_ok=True)
open('../conceito-3/index.html', 'w').write(page(3, 'Conceito 3 · Por tarefa', CSS, body))
