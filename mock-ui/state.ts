import {initialVaults,initialSpaces,initialProjects,initialSnapshots,initialProfiles,initialRules,initialFaults,initialJobs,demoFiles,type Job,type Project,type DemoFile,type Snapshot,id,stamp,matchingRule,revisionFiles} from './model';
const extraProjects:Project[]=[
  {...initialProjects[0],id:'elden',name:'Elden Ring',size:60.8,pinned:false,revision:532,path:'Elden Ring'},
  {...initialProjects[0],id:'blender',name:'Blender Assets',kind:'Assets',size:412.7,pinned:false,revision:304,path:'Blender Assets'},
  {...initialProjects[0],id:'aiassets',name:'AI Models',kind:'Models',size:1060,availability:'Im Vault',pinned:false,revision:67,path:'AI Models'}
];
export const seed={
  vaults:initialVaults,
  spaces:initialSpaces.map(s=>s.id==='steam'?{...s,name:'Gaming',root:'D:\\Vault\\Gaming'}:s),
  projects:[{...initialProjects[0],size:76.4,revision:2934,path:'Cyberpunk 2077'},extraProjects[0],{...initialProjects[1],size:142.8},...extraProjects.slice(1),...initialProjects.slice(2)],
  snapshots:initialSnapshots.map(s=>{const older=s.id.endsWith('old');const manifest=revisionFiles(demoFiles[s.project]??[]);return {...s,...(s.project==='cyber'?{revision:older?2932:2934,date:'03 Dec 2026, 09:12'}:{}),files:older?manifest.slice(0,Math.max(1,manifest.length-1)).map((f,i)=>i===0?{...f,identity:'v0'}:f):manifest}}) as Snapshot[],
  profiles:initialProfiles.map(p=>p.id==='fast'?{...p,name:'ZSTD-1'}:p),
  rules:initialRules,
  conflicts:initialFaults,
  jobs:[{id:'blend-sync',kind:'Sync',target:'Blender Assets',detail:'Publishing verified packs',progress:68,status:'Pausiert',project:'blender'} as Job,...initialJobs.map(j=>({...j,kind:j.project?'Sync':'Refresh index'}))],
  files:{...demoFiles,elden:[{path:'Game/game.dat',size:60.8,archived:true,local:true}],blender:[{path:'assets.blend',size:412.7,archived:true,local:true}],aiassets:[{path:'models.safetensors',size:1060,archived:true,local:false}]} as Record<string,DemoFile[]>,
  settings:{theme:'Light',trigger:'Manual',retention:'Daily · 7',cache:'200',lru:'On',prefetch:'Off',mount:'Off',scheduler:'On',cpu:'4',bandwidth:'100',appIntegration:'Off',encryption:'Off',replication:'Off',appendOnly:'Off'} as Record<string,string>,
  plugins:[{id:'steam',name:'Steam',type:'Application',status:'Enabled',dependency:'Discovery, depots, saves and launch'},{id:'gog',name:'GOG / Epic / Playnite',type:'Application',status:'Available',dependency:'Launcher discovery and lifecycle'},{id:'ide',name:'VS Code / Generic exec',type:'Application',status:'Available',dependency:'Discovery, hooks and launch'},{id:'ai',name:'AI Format Analyzer',type:'Runtime',status:'Enabled',dependency:'Safetensors / GGUF suggestions'},{id:'tensor',name:'Tensor Codec 1.0',type:'Storage format',status:'Enabled',dependency:'Signed decoder bundle · Bitshuffle / ZSTD'}],
  members:[{name:'Alex Morgan',role:'Owner'},{name:'Sam Lee',role:'Writer'},{name:'Taylor Kim',role:'Reader'}],
  devices:[{name:'WORKSTATION',status:'Online',base:'r2934'},{name:'TRAVEL-LAPTOP',status:'Offline',base:'r2932'}],
  log:[{event:'Index generation 42 loaded',detail:'Metadata verified · zero payload bytes',time:'03 Dec 2026, 14:31'},{event:'Interrupted sync',detail:'Studio Archive · previous head retained',time:'03 Dec 2026, 13:06'}],
};
export type State=typeof seed;
export const storageKey='universal-vault-workbench-design1-v1';
export function readState():State{try{const data=localStorage.getItem(storageKey);return data?{...seed,...JSON.parse(data)}:seed}catch{return seed}}
export function scopeFor(s:State,p:Project){return ['global',s.spaces.find(x=>x.id===p.space)?.vault??'',p.space,p.id]}
export function guard(s:State,p:Project,kind:string){
  const vault=s.vaults.find(v=>v.id===s.spaces.find(x=>x.id===p.space)?.vault);
  const items=s.files[p.id]??[];
  const eligible=items.filter(f=>{const policy=matchingRule(f.path,scopeFor(s,p),s.rules)?.policy??'Managed';return f.local&&((f.archived&&policy==='Managed')||policy==='Disposable')});
  if(kind==='Evict')return {eligible, blockers:[p.pinned?'Working copy is pinned.':'',p.inUse?'Application is using this working copy.':'',p.sync!=='Synchron'?'Publish a clean revision and resolve conflicts first.':'',!vault?.online?'Vault is offline.':'',!vault?.qualified?'The selected backend has no qualified eviction fixture.':'',!eligible.length?'No eligible local files.':''].filter(Boolean)};
  const decoder=s.profiles.find(a=>a.id===p.profile)?.decoder;
  const unavailableDecoder=s.plugins.some(a=>a.name===decoder&&a.type==='Storage format'&&a.status!=='Enabled');
  if(kind==='Sync'||kind.startsWith('Hydrate')||['Restore','Rollback'].includes(kind))return {eligible,blockers:[unavailableDecoder?'The required decoder bundle is unavailable.':'',!vault?.online?'Vault is offline.':'',p.inUse?'Application is holding the working copy.':'',p.sync==='Konflikt'?'Resolve the three-way conflict first.':'',kind==='Rollback'&&p.sync==='Geändert'?'Sync or preserve local changes before rolling back.':'',p.kind==='Backup Only'&&kind!=='Sync'?'Backup Only preserves the working copy.':''].filter(Boolean)};
  return {eligible,blockers:[]};
}
export function event(s:State,event:string,detail:string):State{return {...s,log:[{event,detail,time:stamp()},...s.log].slice(0,100)}}
export function finish(s:State,j:Job):State{
  const p=s.projects.find(x=>x.id===j.project);
  if(!p){
    if(j.kind==='Reconnect device')s={...s,devices:s.devices.map(d=>d.name===j.target?{...d,status:'Online'}:d)};
    const detail=j.kind==='Run benchmark'?j.detail:j.target+' · '+j.detail;
    return event(s,j.kind,detail);
  }
  let updated={...p};
  let list=s.files[p.id]??[];
  let snapshots=s.snapshots;
  const snapshot=(rev:number,name:string,pinned=false,profile=updated.profile):Snapshot=>({id:id(),project:p.id,name,revision:rev,date:stamp(),pinned,profile,files:revisionFiles(list)});
  if(j.kind==='Sync')list=list.map(f=>f.local&&!['Local Only','Disposable'].includes(matchingRule(f.path,scopeFor(s,p),s.rules)?.policy??'Managed')?{...f,archived:true}:f);
  if(j.kind==='Rollback'){
    const old=snapshots.find(r=>r.project===p.id&&r.revision===j.revision);
    if(old?.files){const working=list.map(f=>({...f,archived:false}));list=old.files.map(f=>({...f,archived:true,local:false,version:Number(f.identity.slice(1))}));for(const f of working)if(!list.some(a=>a.path===f.path))list.push(f);else list=list.map(a=>a.path===f.path?{...a,local:f.local}:a)}
  }
  if(j.kind==='Sync'||j.kind==='Rollback'){
    if(j.kind==='Rollback'||p.sync==='Geändert'){updated.revision++;snapshots=[snapshot(updated.revision,j.kind==='Rollback'?'Rollback from r'+j.revision:'Sync revision'),...snapshots]}
    updated.lastSync=stamp();
    updated.sync='Synchron';
  }
  if(j.kind.startsWith('Hydrate')){
    list=list.map(f=>{const policy=matchingRule(f.path,scopeFor(s,p),s.rules)?.policy??'Managed';return (j.files?.includes(f.path)??true)&&f.archived&&!['Local Only','Backup Only','Disposable'].includes(policy)?{...f,local:true}:f});
    const archived=list.filter(f=>f.archived);updated.availability=archived.every(f=>f.local)?'Lokal':archived.some(f=>f.local)?'Teilweise':'Im Vault';
  }
  if(j.kind==='Evict'){
    list=list.map(f=>j.files?.includes(f.path)?{...f,local:false}:f);
    const archived=list.filter(f=>f.archived);
    updated.availability=archived.some(f=>f.local)?'Teilweise':'Im Vault';
  }
  if(['Recompression','Rechunking','Hard Disconnect'].includes(j.kind)){
    updated={...updated,profile:j.profile??updated.profile,routing:j.kind==='Hard Disconnect'?[]:updated.routing};
    snapshots=snapshots.map(x=>x.project===p.id?{...x,profile:updated.profile}:x);
  }
  return event({...s,projects:s.projects.map(x=>x.id===p.id?updated:x),snapshots,files:{...s.files,[p.id]:list}},j.kind,j.target+' · '+j.detail);
}
export function tick(s:State):State{
  const active=s.jobs.find(j=>j.status==='Läuft');
  if(!active)return s;
  const progress=Math.min(100,active.progress+13);
  if(active.scenario&&active.scenario!=='Normal'&&progress>=52){
    const detail=active.scenario+' · journal retained, prior revision still readable';
    return event({...s,jobs:s.jobs.map(j=>j.id===active.id?{...j,progress,status:'Fehler',detail}:j)},active.kind,detail);
  }
  if(progress<100)return {...s,jobs:s.jobs.map(j=>j.id===active.id?{...j,progress}:j)};
  const project=s.projects.find(p=>p.id===active.project);
  const blockers=project?guard(s,project,active.kind).blockers:[];
  if(blockers.length)return event({...s,jobs:s.jobs.map(j=>j.id===active.id?{...j,status:'Fehler',detail:blockers.join(' ')}:j)},active.kind,blockers.join(' '));
  const result=finish(s,active);
  return {...result,jobs:result.jobs.map(j=>j.id===active.id?{...j,progress,status:'Fertig'}:j)};
}
