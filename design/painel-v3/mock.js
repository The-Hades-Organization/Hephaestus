/* Roteador e tema dos mocks: roda direto do disco. Telas: [data-screen]; abas: [data-tabset] com [data-tabbtn]/[data-tab]. */
(function(){
var root=document.documentElement,K='hephaestus-v3-tema';
function setTema(t){root.setAttribute('data-tema',t);try{localStorage.setItem(K,t)}catch(e){}var b=document.getElementById('tema');if(b){b.textContent=t==='escuro'?'Claro':'Escuro';b.setAttribute('aria-pressed',t==='escuro')}}
var s=null;try{s=localStorage.getItem(K)}catch(e){}
var q=(location.search.match(/tema=(claro|escuro)/)||[])[1];
setTema(q||s||(matchMedia('(prefers-color-scheme: dark)').matches?'escuro':'claro'));
document.addEventListener('click',function(e){
 var t=e.target.closest('#tema');if(t){setTema(root.getAttribute('data-tema')==='escuro'?'claro':'escuro');return}
 var b=e.target.closest('[data-tabbtn]');if(b){var set=b.closest('[data-tabset]');set.querySelectorAll('[data-tabbtn]').forEach(function(x){x.removeAttribute('aria-current')});b.setAttribute('aria-current','page');var id=b.getAttribute('data-tabbtn');set.querySelectorAll('[data-tab]').forEach(function(p){p.hidden=p.getAttribute('data-tab')!==id});e.preventDefault()}
});
function route(){var h=(location.hash||'#frota').slice(1).split('/')[0];if(!document.querySelector('[data-screen="'+h+'"]'))h='frota';
 document.querySelectorAll('[data-screen]').forEach(function(x){x.classList.toggle('on',x.getAttribute('data-screen')===h)});
 var nav={frota:'frota',app:'frota',incidente:'frota',hosts:'hosts'}[h]||h;
 document.querySelectorAll('.cab nav a[data-nav]').forEach(function(a){if(a.getAttribute('data-nav')===nav)a.setAttribute('aria-current','page');else a.removeAttribute('aria-current')});
 window.scrollTo(0,0)}
window.addEventListener('hashchange',route);route();
})();
