import assert from 'node:assert/strict';
import {test} from 'node:test';
import {Fields,fits,insertionFits,fieldSelector,fieldLimit,INPUT_BYTES} from './fields.mjs';
const area=(field,value='')=>({field,value,selectionStart:value.length,selectionEnd:value.length,getAttribute(name){return name==='data-field'?this.field:null;},setSelectionRange(start,end){this.selectionStart=start;this.selectionEnd=end;}});
function fixture(value=''){
  const messages=[],draft=area('draft:3f1a',value),path=area('folder-path','/tmp'),all=[draft,path];
  const root={
    querySelector:selector=>all.find(el=>fieldSelector(el.field)===selector),
    querySelectorAll:()=>all,contains:target=>all.includes(target),
  };
  const fields=new Fields(message=>messages.push(message));fields.remember(draft);fields.seen.add(draft);fields.seen.add(path);
  return {fields,messages,draft,path,root,all};
}
test('typing sends one field message per sequence; the last typing survives an old accepted render and is resent',()=>{
  const {fields,messages,draft,root}=fixture('ab');fields.input(draft,1);
  draft.value='abc';draft.selectionStart=draft.selectionEnd=3;fields.input(draft,1);
  assert.deepEqual(messages,[{kind:'field',sequence:1,field:'draft:3f1a',value:'ab',edit:1}],'typing while awaiting the accepted frame coalesces');
  const resend=fields.apply(root,{'draft:3f1a':'ab'},()=>{draft.value='old VDOM write';});
  assert.equal(draft.value,'abc');assert.equal(draft.selectionStart,3);
  for(const target of resend)fields.resend(target,2);
  assert.deepEqual(messages.at(-1),{kind:'field',sequence:2,field:'draft:3f1a',value:'abc',edit:2});
  assert.deepEqual(fields.apply(root,{'draft:3f1a':'abc'},()=>{}),[]);assert.equal(fields.dirty.size,0);
  fields.apply(root,{'draft:3f1a':''},()=>{});assert.equal(draft.value,'','a clean programmatic clear works');
});
test('UTF8 insertion and paste rejection preserve the last valid draft and selection',()=>{
  const value='界'.repeat(Math.floor(INPUT_BYTES/3))+'a'.repeat(INPUT_BYTES%3);assert.equal(new TextEncoder().encode(value).byteLength,INPUT_BYTES);
  const {fields,messages,draft}=fixture(value);fields.input(draft,1);
  let prevented=false;fields.before({target:draft,inputType:'insertText',data:'x',preventDefault(){prevented=true;}});
  assert.ok(prevented);assert.equal(draft.value,value);assert.equal(draft.selectionStart,value.length);
  prevented=false;fields.paste({target:draft,clipboardData:{getData:()=> '界'},preventDefault(){prevented=true;}});
  assert.ok(prevented);assert.deepEqual(messages.at(-1),{kind:'input_rejected',reason:'limit'});
  draft.selectionStart=0;draft.selectionEnd=1;assert.ok(insertionFits(draft,'a'));
  assert.ok(fits('a'.repeat(INPUT_BYTES)));assert.ok(!fits('a'.repeat(INPUT_BYTES+1)));assert.ok(!fits('界'.repeat(Math.floor(INPUT_BYTES/3)+1)));
  const other=area('folder-path','x'.repeat(INPUT_BYTES));fields.before({target:other,inputType:'insertText',data:'y',preventDefault(){prevented=false;}});
  assert.equal(prevented,false,'every declared field is limited, not only drafts');
  fields.before({target:{getAttribute:()=>null,value,selectionStart:0,selectionEnd:0},inputType:'insertText',data:'x'.repeat(INPUT_BYTES+1),preventDefault(){throw new Error('undeclared');}});
});
test('IME is not overwritten or sent during composition; an oversize commit restores the valid text',()=>{
  const value='界'.repeat(Math.floor(INPUT_BYTES/3))+'a'.repeat(INPUT_BYTES%3);const {fields,messages,draft,root}=fixture(value);
  fields.input(draft,1);fields.start(draft);draft.value=value+'語';fields.input(draft,1);fields.input(draft,1);
  const count=messages.length;
  assert.deepEqual(fields.apply(root,{'draft:3f1a':'old'},()=>{draft.value='mutated';}),[]);
  assert.equal(draft.value,value+'語');assert.equal(messages.length,count,'nothing is sent while composing');
  assert.deepEqual(fields.values(root),[],'a composing field is not listed in a batch');
  fields.end(draft,2);assert.equal(draft.value,value);
  assert.deepEqual(messages.at(-2),{kind:'input_rejected',reason:'limit'});assert.equal(messages.at(-1).value,value);assert.equal(messages.at(-1).sequence,2);
  fields.apply(root,{'draft:3f1a':value},()=>{});assert.equal(fields.dirty.size,0);
});
test('composition end commits the text once; another field types normally during composition',()=>{
  const {fields,messages,draft,path}=fixture('');
  fields.start(draft);draft.value='に';fields.input(draft,3);assert.equal(messages.length,0);
  path.value='/tmp/x';fields.input(path,3);assert.equal(messages.length,1);
  draft.value='日本';fields.end(draft,3);
  assert.deepEqual(messages.at(-1),{kind:'field',sequence:3,field:'draft:3f1a',value:'日本',edit:3});assert.equal(fields.composing,null);
});
test('null releases a field; a frame without the field leaves it alone but resends lost typing once',()=>{
  const {fields,messages,draft,path,root}=fixture('abc');fields.input(draft,1);
  assert.deepEqual(fields.apply(root,{'folder-path':'/tmp'},()=>{}),[draft],'the first frame may have been missed by Rust: one blind resend');
  assert.equal(draft.value,'abc');assert.equal(fields.dirty.has(draft),true);
  assert.deepEqual(fields.apply(root,{},()=>{}),[],'no loop when Rust never echoes');
  fields.input(draft,5);assert.equal(messages.at(-1).sequence,5);assert.equal(fields.dirty.get(draft).tries,0);
  fields.apply(root,{'draft:3f1a':null},()=>{});assert.equal(fields.dirty.size,0);assert.equal(draft.value,'abc','release keeps the element text');
  fields.input(path,6);fields.apply(root,{'folder-path':'/tmp'},()=>{});assert.equal(fields.dirty.has(path),false);
});
test('selection is restored for every declared field and detached fields are forgotten',()=>{
  const {fields,path,root,all,draft}=fixture('');
  path.value='/tmp/ab';path.selectionStart=1;path.selectionEnd=3;fields.input(path,1);
  const resend=fields.apply(root,{'folder-path':'/tmp'},()=>{path.value='x';path.selectionStart=path.selectionEnd=0;});
  assert.equal(path.value,'/tmp/ab');assert.deepEqual([path.selectionStart,path.selectionEnd],[1,3]);assert.deepEqual(resend,[path]);
  all.splice(all.indexOf(path),1);fields.apply(root,{},()=>{});assert.equal(fields.dirty.size,0);assert.equal(all[0],draft);
});
test('a field element created later takes the last accepted text of its id',()=>{
  const {fields,root,all}=fixture('');
  fields.apply(root,{'draft:3f1a':'kept'},()=>{});
  const fresh=area('draft:3f1a','');all[0]=fresh;
  fields.apply(root,{},()=>{});assert.equal(fresh.value,'kept');
  assert.equal(fieldSelector('a"b\\c'),'[data-field="a\\"b\\\\c"]');
});

test('rejection resets only the rejected edit and stops resending; newer typing survives',()=>{
  const {fields,draft,root}=fixture('x'.repeat(1025));
  fields.input(draft,1);const rejected=fields.dirty.get(draft).edit;
  assert.deepEqual(fields.apply(root,{'draft:3f1a':'accepted'},()=>{}, {'draft:3f1a':rejected}),[draft]);
  assert.equal(draft.value,'accepted');assert.equal(fields.dirty.size,1);
  fields.apply(root,{'draft:3f1a':'accepted'},()=>{});assert.equal(fields.dirty.size,0);
  draft.value='rejected';fields.input(draft,2);const old=fields.dirty.get(draft).edit;
  draft.value='newer';fields.input(draft,2);
  assert.deepEqual(fields.apply(root,{'draft:3f1a':'accepted'},()=>{}, {'draft:3f1a':old}),[draft]);
  assert.equal(draft.value,'newer');
});

test('a send in the same batch clears the text it read: Rust\'s newer empty value wins, newer typing still survives',()=>{
  const {fields,messages,draft,root}=fixture('');
  draft.value='hello';fields.input(draft,1);const edit=fields.dirty.get(draft).edit;
  assert.deepEqual(fields.apply(root,{'draft:3f1a':''},()=>{},{},{'draft:3f1a':edit}),[]);
  assert.equal(draft.value,'','the composer is empty after Enter');assert.equal(fields.dirty.size,0);
  draft.value='a';fields.input(draft,2);draft.value='ab';fields.input(draft,2);const newer=fields.dirty.get(draft).edit;
  assert.deepEqual(fields.apply(root,{'draft:3f1a':''},()=>{},{},{'draft:3f1a':newer-1}),[draft]);
  assert.equal(draft.value,'ab','typing past the applied edit is kept and resent');assert.ok(messages.length>=1);
});

test('releasing another field never reuses an edit number or replays its old rejection',()=>{
  const {fields,draft,path,root}=fixture('old');
  fields.input(draft,1);const old=fields.dirty.get(draft).edit;
  fields.release(path);
  draft.value='newer';fields.input(draft,1);
  assert.ok(fields.dirty.get(draft).edit>old,'one page owns a monotonic edit sequence across all fields');
  fields.apply(root,{'draft:3f1a':'accepted'},()=>{}, {'draft:3f1a':old});
  assert.equal(draft.value,'newer','a delayed rejection can only reset the edit it rejected');
});

test('search UTF8 limit applies before insertion and after composition',()=>{
  const {fields,root,all}=fixture();const search=area('palette','x'.repeat(1024));all.push(search);fields.remember(search);
  let prevented=false;fields.before({target:search,inputType:'insertText',data:'x',preventDefault(){prevented=true;}});
  assert.equal(prevented,true);fields.start(search);search.value+='界';fields.end(search,1);
  assert.equal(search.value.length,1024);assert.equal(fields.ready(root,fields.values(root)),true);
});
test('the provider flow fields are short single lines like the palette and the folder path',()=>{
  for(const id of ['catalog-search','custom-url','model-filter'])assert.equal(fieldLimit(area(id)),1024,id);
  assert.equal(fieldLimit(area('session-name')),256);assert.equal(fieldLimit(area('draft:3f1a')),INPUT_BYTES);
  const {fields,root,all}=fixture();const input=area('custom-url','8'.repeat(1024));all.push(input);fields.remember(input);
  assert.equal(insertionFits(input,'1'),false);
});
