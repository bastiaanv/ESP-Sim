function sendPerson(){
  ['cgmSourceIn','cgmIsfIn','cgmIcrIn','cgmBasalIn'].forEach(id=>cgmEdited[id]=false);
  cgmSend({command:'cgmPattern', pattern:1, source:+$('cgmSourceIn').value,
    isf:Math.round(+$('cgmIsfIn').value), icr:Math.round(+$('cgmIcrIn').value), basalNeed:Math.round(+$('cgmBasalIn').value*100)}, 'Now the virtual person');
}
$('cgmPersonSet').onclick = ()=>{ ['cgmSourceIn','cgmIsfIn','cgmIcrIn','cgmBasalIn'].forEach(id=>cgmEdited[id]=false);
  cgmSend({command:'cgmPattern', pattern:1, source:+$('cgmSourceIn').value,
    isf:Math.round(+$('cgmIsfIn').value), icr:Math.round(+$('cgmIcrIn').value), basalNeed:Math.round(+$('cgmBasalIn').value*100)}, 'Applied'); };
$('cgmSnack').onclick = ()=>cgmSend({command:'cgmEat', grams:20}, 'The person has a snack');
$('cgmExercise').onclick = ()=>cgmSend({command:'cgmExercise', minutes:45}, 'The person goes for a run');
function showPersonFields(c, active){
  if(!cgmEdited.cgmSourceIn) $('cgmSourceIn').value = String(c.insulinSource);
  if(!cgmEdited.cgmIsfIn && document.activeElement!==$('cgmIsfIn')) $('cgmIsfIn').value = c.isf;
  if(!cgmEdited.cgmIcrIn && document.activeElement!==$('cgmIcrIn')) $('cgmIcrIn').value = c.icr;
  if(!cgmEdited.cgmBasalIn && document.activeElement!==$('cgmBasalIn')) $('cgmBasalIn').value = (c.basalNeed/100).toFixed(2);
  if(!active){ $('cgmPersonInfo').textContent=''; return; }
  /* An AID shows its IOB above its scheduled basal: so does this, above the
   * person's basal need, beside the whole amount. */
  const net = c.iobBasal != null ? c.iob - c.iobBasal : null;
  const parts = ['True glucose '+c.trueGlucose+' mg/dL',
    net != null ? 'insulin on board '+(net>=0?'':'−')+Math.abs(net).toFixed(2)+' U above the basal need ('+c.iob.toFixed(2)+' U in all)'
                : 'insulin on board '+c.iob.toFixed(2)+' U'];
  if(c.lastMeal) parts.push('last ate '+c.lastFood+' ('+c.lastMealGrams+' g) at '+hm(c.lastMeal));
  if(c.nextMeal) parts.push('next: '+c.nextFood+' ('+c.nextMealGrams+' g) around '+hm(c.nextMeal));
  $('cgmPersonInfo').textContent = parts.join(' · ');
}
