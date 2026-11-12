// Viewport evidence is display-only. The Host still owns the pending nonce and the approval gate.
export function reviewedThrough(previous,top,height,total){
  return top<=previous+1?Math.max(previous,Math.min(total,top+height)):previous;
}
const revealedFailures=new WeakMap();
export function inspectDocuments(root,push,progress=new WeakMap()){
  for(const doc of root.querySelectorAll('[data-result-failed=true]')){
    if(doc.closest('[inert],[hidden]'))continue;
    const entry=doc.getAttribute('data-result-entry');
    if(revealedFailures.get(doc)===entry)continue;
    const failure=doc.querySelector('[data-failure]');if(!failure)continue;
    doc.scrollTop+=failure.getBoundingClientRect().top-doc.getBoundingClientRect().top-doc.clientHeight/3;
    revealedFailures.set(doc,entry);
  }
  for(const end of root.querySelectorAll('[data-review-end],[data-load-more]')){
    const doc=end.closest('.viewer-document');if(!doc||end.closest('[inert],[hidden],details:not([open])'))continue;
    const box=doc.getBoundingClientRect(),point=end.getBoundingClientRect();
    let top=Math.max(0,box.top),bottom=Math.min(globalThis.innerHeight,box.bottom);
    for(let parent=doc.parentElement;parent&&parent!==root;parent=parent.parentElement){
      if(parent.matches('.history,.approval-dock,.session-sidebar,.modal-body')){const bounds=parent.getBoundingClientRect();top=Math.max(top,bounds.top);bottom=Math.min(bottom,bounds.bottom);}
    }
    for(const control of doc.closest?.('.history')?.querySelectorAll?.(':scope > .approval-jump,:scope > .history-bar')??[]){
      const bar=control.getBoundingClientRect();if(bar.height>0&&bar.top<bottom&&bar.bottom>top)top=Math.max(top,bar.bottom);
    }
    if(box.height<=0||bottom<=top)continue;
    if(end.hasAttribute('data-review-end')){
      const nonce=end.getAttribute('data-review-end'),prior=progress.get(doc);
      const same=prior?.nonce===nonce&&prior.width===box.width&&prior.height===doc.scrollHeight;
      const through=reviewedThrough(same?prior.through:0,doc.scrollTop+top-box.top,bottom-top,doc.scrollHeight);progress.set(doc,{nonce,through,width:box.width,height:doc.scrollHeight});
      const count=doc.closest?.('.approval-card')?.querySelector('[data-review-progress]');
      if(count){const page=Math.max(1,bottom-top);count.textContent=`(${Math.min(Math.ceil(through/page),Math.ceil(doc.scrollHeight/page))}/${Math.ceil(doc.scrollHeight/page)})`;}
      if(through<doc.scrollHeight-1||point.bottom>bottom||point.top<top)continue;
    }else if(point.top>bottom+120)continue;
    const target=end.matches('button')?end:end.querySelector('button');
    if(target&&!target.disabled)push('click',target);
  }
}

// This moves the document only; inspectDocuments and the Host ACK own completion.
export function advanceReview(target,inspect){
  const button=target?.closest?.('[data-review-next]');if(!button)return false;
  const card=button.closest('.approval-card'),details=card?.querySelector('.approval-evidence'),doc=card?.querySelector('.review-document');
  if(!details||!doc)return true;
  if(!details.open){details.open=true;doc.scrollTop=0;}else{inspect();doc.scrollTop+=Math.max(1,doc.clientHeight*.8);}
  (card.querySelector('.approval-review')||doc).scrollIntoView({block:'nearest'});return true;
}
