/* Só para o mock: janela de tempo, filtro do histórico e detalhe do marcador por toque.
   Na implementação, a janela vira htmx (o servidor devolve a régua de 6 h ou de 24 h) e o filtro vira parâmetro de consulta. */
(function(){
var raiz=document.getElementById('raiz');
function jan(j){raiz.setAttribute('data-jan',j);document.querySelectorAll('[data-jan]').forEach(function(b){if(b.tagName==='BUTTON')b.setAttribute('aria-pressed',b.getAttribute('data-jan')===j)})}
jan(matchMedia('(max-width: 720px)').matches?'6':'24');
function fecha(){document.querySelectorAll('.mk.open').forEach(function(m){m.classList.remove('open');m.querySelector('.mb').setAttribute('aria-expanded','false')})}
document.addEventListener('click',function(e){
 var j=e.target.closest('button[data-jan]');if(j){jan(j.getAttribute('data-jan'));fecha();return}
 var f=e.target.closest('[data-f]');if(f){f.parentNode.querySelectorAll('[data-f]').forEach(function(x){x.setAttribute('aria-pressed',x===f)});var k=f.getAttribute('data-f');document.querySelectorAll('.feed li[data-k]').forEach(function(li){li.hidden=k!=='tudo'&&li.getAttribute('data-k')!==k});return}
 var b=e.target.closest('.mb');var m=b&&b.parentNode;var ja=m&&m.classList.contains('open');fecha();
 if(m&&!ja){m.classList.add('open');b.setAttribute('aria-expanded','true')}
});
document.addEventListener('keydown',function(e){if(e.key==='Escape')fecha()});
})();
