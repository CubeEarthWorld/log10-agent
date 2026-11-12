export const INPUT_BYTES=131072;
export const CONTROL_BYTES=16*1024;
export const INPUT_FRAME_BYTES=6*INPUT_BYTES+CONTROL_BYTES;
export const DRAFT_BYTES=256*1024;
// Keep the previous complete metadata allowance; larger bodies do not enlarge layout.
export const PRESENTATION_METADATA_BYTES=256*1024;
export const PRESENTATION_BYTES=6*DRAFT_BYTES+PRESENTATION_METADATA_BYTES;
export const utf8Bytes=value=>new TextEncoder().encode(value).byteLength;
export const fits=value=>value.length<=INPUT_BYTES&&utf8Bytes(value)<=INPUT_BYTES;
export function draftsFit(views,replacing,draft){
  if(!fits(draft))return false;
  let bytes=utf8Bytes(draft);
  for(const [id,state] of views)if(id!==replacing){bytes+=utf8Bytes(state.draft||'');if(bytes>DRAFT_BYTES)return false;}
  return bytes<=DRAFT_BYTES;
}
export const SECRET_BYTES=4096;
