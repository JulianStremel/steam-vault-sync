import {useState,type ReactNode} from 'react';
import {Badge,Button,Dialog,Field,Select,Table} from './ui';
import {type State,event,guard,scopeFor,seed} from './state';
import {type Project,type Snapshot,type FilePolicy,type Job,formatSize,id,matchingRule,stamp,revisionFiles} from './model';
export type Request={kind:string;p?:string;s?:Snapshot};
type Props={request:Request;state:State;space:string;close:()=>void;update:(fn:(s:State)=>State)=>void;queue:(job:Omit<Job,'id'|'status'|'progress'>)=>void;openProject:(p:string,w:string)=>void;flash:(s:string)=>void;open:(kind:string,p?:Project,s?:Snapshot)=>void};
export function ActionDialog({request,state,space,close,update,queue,openProject,flash,open}:Props){
  const {kind,s:snap}=request;
  const p=state.projects.find(x=>x.id===request.p);
  const scope=state.spaces.find(x=>x.id===(p?.space??space))??state.spaces[0];
  const [values,setValues]=useState<Record<string,string>>({});
  const [step,setStep]=useState(0);
  const [selected,setSelected]=useState<string[]>([]);
  const [checked,setChecked]=useState(false);
  const get=(k:string,fallback='')=>values[k]??fallback;
  const set=(k:string,v:string)=>setValues(x=>({...x,[k]:v}));
  const input=(key:string,label:string,placeholder='',fallback='',required=true)=><Field label={label}><input value={get(key,fallback)} onChange={e=>set(key,e.target.value)} placeholder={placeholder} required={required}/></Field>;
  const choose=(key:string,label:string,options:(string|[string,string])[],fallback='')=><Field label={label}><Select value={get(key,fallback)} onChange={v=>set(key,v)} options={options}/></Field>;
  const description='Changes apply to demo data in this browser.';
  const files=p?state.files[p.id]??[]:[];
  let body:ReactNode;
  let submit='Save';
  let disabled=false;
  let apply:(()=>void)|undefined;
  const commit=(f:(s:State)=>State,message:string)=>{update(x=>event(f(x),kind,message));flash(message);close()};
  const changeProject=(f:(p:Project)=>Project)=> (x:State)=>({...x,projects:x.projects.map(a=>a.id===p?.id?f(a):a)});
  const enqueue=(extra:Partial<Job>={})=>{queue({kind,target:p?.name??snap?.name??'Universal Vault',project:p?.id,detail:'Simulation · verified staging and journal',scenario:get('scenario','Normal'),...extra});close()};
  const planCheck=<label className="check"><input type="checkbox" checked={checked} onChange={e=>setChecked(e.target.checked)}/> I reviewed the demo plan</label>;
  const failure=choose('scenario','Simulated result',['Normal','Network interrupted','Local disk full','Vault disk full','Commit interrupted','Stale HEAD','Missing decoder'],'Normal');
  const currentConflict=state.conflicts.find(c=>c.project===p?.id&&!c.resolved);
  if(['Hydrate','Hydrate selected files','Sync','Evict','Restore','Rollback','Recompression','Rechunking','Hard Disconnect','Legacy vault migration'].includes(kind)&&p){
    const checkedPlan=guard(state,p,kind);
    const historicalDecoder=state.profiles.find(r=>r.id===snap?.profile)?.decoder;
    const blocked=[...checkedPlan.blockers,...(state.plugins.some(a=>a.name===historicalDecoder&&a.status!=='Enabled')?['The selected revision requires an unavailable decoder.']:[])];
    const migration=['Recompression','Rechunking','Hard Disconnect','Legacy vault migration'].includes(kind);
    const targetProfile=get('profile',p.profile);
    const partial=kind==='Hydrate selected files';
    const candidates=files.filter(f=>f.archived&&(!f.local||kind==='Restore'));
    const planned=kind==='Evict'?checkedPlan.eligible:partial?candidates.filter(f=>selected.includes(f.path)):candidates;
    const warnings=kind==='Evict'?'Only eligible working-copy files are listed. Protected, untracked and backup-only files stay local.':migration?'Streaming reads from the source domain. Historical references switch only after verification.':'Existing divergent paths require conflict resolution. Archived content is verified before use.';
    body=<><p><strong>{p.name}</strong> · {snap?'r'+snap.revision:'base r'+p.revision}</p>{blocked.length>0&&<div className="callout warn"><b>Blocked</b><ul>{blocked.map(b=><li key={b}>{b}</li>)}</ul>{currentConflict&&<Button onClick={()=>open('Resolve conflict',p)}>Resolve conflict</Button>}</div>}{step===0?<>{migration&&kind!=='Hard Disconnect'&&choose('profile','Target encoding profile',state.profiles.map(a=>[a.id,a.name]),p.profile)}{kind==='Rechunking'&&choose('chunk','Chunking',['FastCDC · 8 MiB','Fixed · 16 MiB','Fixed · 4 MiB'],'FastCDC · 8 MiB')}{kind==='Legacy vault migration'&&input('destination','New vault root','E:\\NewVault')}{kind==='Restore'&&input('destination','Restore to a separate path','D:\\Restore','D:\\Restore')}{partial&&<div className="checks">{candidates.map(f=><label key={f.path}><input type="checkbox" checked={selected.includes(f.path)} onChange={e=>setSelected(e.target.checked?[...selected,f.path]:selected.filter(a=>a!==f.path))}/>{f.path} · {formatSize(f.size)}</label>)}{!candidates.length&&<p>No archived files are missing.</p>}</div>}{failure}</>:<><div className="callout">{warnings}</div><dl className="metadata mini"><div><dt>Action</dt><dd>{kind}</dd></div><div><dt>{migration?'Estimated peak storage':'Eligible paths'}</dt><dd>{migration?formatSize(p.size*1.35):planned.length}</dd></div>{migration&&<div><dt>Retained revisions</dt><dd>{state.snapshots.filter(x=>x.project===p.id).length} · {state.profiles.find(a=>a.id===targetProfile)?.decoder}</dd></div>}{kind==='Sync'&&<div><dt>Upload estimate</dt><dd>{p.sync==='Synchron'?'0 payload bytes · no new revision':'Only new unique chunks'}</dd></div>}</dl>{planned.length>0&&<ul className="file-plan">{planned.map(f=><li key={f.path}>{f.path} · {formatSize(f.size)}</li>)}</ul>}{planCheck}</>}</>;
    submit=step===0?'Preview dry run':'Start simulated operation';
    disabled=blocked.length>0||(partial&&!selected.length)||(step>0&&!checked);
    apply=()=>step===0?setStep(1):enqueue({profile:migration?targetProfile:undefined,revision:snap?.revision,files:partial||kind==='Evict'?planned.map(f=>f.path):undefined,detail:kind==='Restore'?'Separate restore target · '+get('destination','D:\\Restore'):kind==='Rechunking'?get('chunk','FastCDC · 8 MiB')+' · byte identity verified':'Plan reviewed · journal enabled'});
  }else if(kind==='New Project'||kind==='Discover projects'||kind==='Checkout copy'){
    const discover=kind==='Discover projects';
    const name=kind==='Checkout copy'?(p?.name??'Project')+' · r'+snap?.revision:discover?get('candidate','Hades II'):'';
    const selectedSpace=get('workspace',scope.id);
    body=<>{discover?choose('candidate','Discovered projects',['Hades II','Portal 2','Unreal sample project','GGUF model collection'],'Hades II'):input('name','Project name','Game, repository or archive',name)}{choose('workspace','Workspace',state.spaces.map(w=>[w.id,w.name]),scope.id)}{input('paths','Managed paths (one per line or comma)','project, assets',p?.path??(discover?'steamapps/common/'+name:''))}{choose('profile','Primary encoding profile',state.profiles.map(a=>[a.id,a.name]),p?.profile??'fast')}{choose('type','Integration',['Generic','Steam','Git / IDE','Safetensors','Backup Only'],discover?'Steam':p?.kind??'Generic')}</>;
    submit=discover?'Register discovered project':'Create project';
    apply=()=>{const newId=id();const paths=get('paths',p?.path??(discover?'steamapps/common/'+name:'')).split(/[,\n]/).map(x=>x.trim()).filter(Boolean);if(!paths.length||paths.some(a=>a.startsWith('/')||a.startsWith('\\')||a.includes(':')||a.split(/[\\/]/).includes('..'))){flash('Use relative paths inside the workspace.');return}const collision=state.projects.some(a=>a.space===selectedSpace&&paths.some(path=>a.path.split(', ').some(old=>{const from=old.toLowerCase(),to=path.toLowerCase();return from===to||from.startsWith(to+'/')||to.startsWith(from+'/')})));if(collision){flash('A registered project already owns one of these paths.');return}commit(x=>({...x,projects:[...x.projects,{id:newId,name:get('name',name).trim(),space:selectedSpace,kind:get('type',discover?'Steam':p?.kind??'Generic'),size:p?.size??0,availability:kind==='Checkout copy'?'Im Vault':'Lokal',sync:kind==='Checkout copy'?'Synchron':'Geändert',pinned:false,inUse:false,revision:snap?.revision??0,profile:get('profile',p?.profile??'fast'),path:paths.join(', ')}],files:{...x.files,[newId]:kind==='Checkout copy'?files.map(f=>({...f,local:false})):paths.map(path=>({path,size:0,local:true,archived:false}))}}),'Project registered');openProject(newId,selectedSpace)};
  }else if(kind==='Add vault'||kind==='Register workspace'){
    const vault=kind==='Add vault';
    body=<>{input('name',vault?'Vault name':'Workspace name')}{vault?choose('type','Backend',['Local filesystem','SMB / UNC','NFS','S3','Vault Server','iSCSI / Block storage'],'SMB / UNC'):choose('vault','Vault',state.vaults.map(v=>[v.id,v.name]),state.vaults[0]?.id)}{input('path',vault?'Backend location':'Local workspace root',vault?'SMB path or endpoint':'D:\\Workspace')}{input('capacity',vault?'Capacity (GB)':'Cache budget (GB)','200',vault?'2000':'200')}</>;
    apply=()=>{const capacity=Number(get('capacity',vault?'2000':'200'));if(!Number.isFinite(capacity)||capacity<=0){flash('Enter a positive capacity.');return}const name=get('name').trim(),path=get('path').trim();if(!name||!path)return;
    const newId=id();commit(x=>vault?{...x,vaults:[...x.vaults,{id:newId,name,type:get('type','SMB / UNC'),path,used:0,capacity,online:true,qualified:get('type')==='Local filesystem'}]}:{...x,spaces:[...x.spaces,{id:newId,name,kind:'Generic',vault:get('vault',state.vaults[0].id),root:path,limit:capacity,routing:[]}]},vault?'Vault registered':'Workspace registered');if(!vault)openProject('',newId)};
  }else if(kind==='Project settings'||kind==='Edit paths'||kind==='Workspace settings'){
    body=p?<>{input('name','Project name','',p.name)}{input('paths','Managed paths','',p.path)}{choose('trigger','Sync trigger',['Inherit','Manual','On application exit','File events · 60 s','Every 30 min'],state.settings[p.id+'.trigger']??'Inherit')}<p>Encoding is changed through a migration plan.</p></>:<>{input('name','Workspace name','',scope.name)}{input('paths','Workspace root','',scope.root)}{input('limit','Cache budget (GB)','',String(scope.limit))}</>;
    apply=()=>p?commit(x=>({...changeProject(y=>({...y,name:get('name',p.name),path:get('paths',p.path)}))(x),settings:{...x.settings,[p.id+'.trigger']:get('trigger',state.settings[p.id+'.trigger']??'Inherit')}}),'Project settings updated'):commit(x=>({...x,spaces:x.spaces.map(w=>w.id===scope.id?{...w,name:get('name',w.name),root:get('paths',w.root),limit:Number(get('limit',String(w.limit)))||w.limit}:w)}),'Workspace updated');
  }else if(kind==='Resolve conflict'&&currentConflict&&p){
    body=<><p><b>{currentConflict.path}</b> · {currentConflict.reason}</p><Table cols={['Base','Local','Vault']} rows={[{key:'compare',cells:[currentConflict.base,currentConflict.local,currentConflict.remote]}]}/>{choose('choice','Resolution',['Keep local','Use vault (preserve local copy)','Keep both'],'Keep both')}</>;
    submit='Apply resolution';
    apply=()=>commit(x=>{const choice=get('choice','Keep both');const list=x.files[p.id]??[];const file=list.find(f=>f.path===currentConflict.path);const resolved=changeProject(a=>({...a,sync:'Geändert'}))(x);return {...resolved,conflicts:x.conflicts.map(c=>c.id===currentConflict.id?{...c,resolved:choice}:c),files:{...x.files,[p.id]:file&&choice!=='Keep local'?[...list,{...file,path:file.path+(choice==='Keep both'?'.vault-copy':'.local-backup'),local:true,archived:false}]:list}}},'Conflict resolved. Review and sync the result.');
  }else if(kind==='Simulate conflict'||kind==='Simulate concurrent commit'){
    body=<div className="callout">Device A publishes a new HEAD while device B still has local changes from the old base. Device B retains its base and opens a three-way conflict.</div>;
    submit='Create demo conflict';
    disabled=!p;
    apply=()=>p&&commit(x=>({...changeProject(a=>({...a,sync:'Konflikt'}))(x),conflicts:[{id:id(),project:p.id,path:files[0]?.path??'content.dat',base:'Base · f5a1c9b2',local:'Local modified · b1e88ca9',remote:'Remote modified · 627e2ba5',reason:'Divergent changes after the expected HEAD moved.'},...x.conflicts]}),'Three-way conflict recorded');
  }else if(kind==='Simulate local edit'||kind==='Simulate lock'||kind==='Stop application'||kind==='Launch'){
    body=<p>{p?.name} · {kind==='Launch'&&p?.availability!=='Lokal'?'The project must be hydrated before starting it.':'This updates the working copy state in the simulation.'}</p>;
    if(kind==='Launch'&&p?.availability!=='Lokal')body=<>{body}<Button onClick={()=>open('Hydrate',p)}>Open hydration plan</Button></>;
    else {submit=kind;apply=()=>commit(x=>{const next=changeProject(a=>kind==='Simulate local edit'?{...a,sync:'Geändert'}:{...a,inUse:kind==='Simulate lock'?!a.inUse:kind==='Launch'})(x);return kind==='Simulate local edit'&&p?{...next,files:{...next.files,[p.id]:files.map((f,i)=>i===0?{...f,version:(f.version??1)+1}:f)}}:next},kind+' · '+p?.name)}
  }else if(kind==='New snapshot'&&p){
    body=<>{input('name','Snapshot label','Before update')}<label className="check"><input type="checkbox" checked={checked} onChange={e=>setChecked(e.target.checked)}/> Protect from retention</label><p>References committed revision r{p.revision}.</p></>;
    apply=()=>commit(x=>({...x,snapshots:[{id:id(),project:p.id,name:get('name').trim(),revision:p.revision,date:stamp(),pinned:checked,profile:p.profile,files:revisionFiles(files)},...x.snapshots]}),'Snapshot created');
  }else if(kind==='Compare revision'&&p&&snap){
    const current=revisionFiles(files), prior=snap.files??current;
    const paths=[...new Set([...prior.map(f=>f.path),...current.map(f=>f.path)])];
    body=<><p>{snap.name} · r{snap.revision} → r{p.revision}</p><Table cols={['Path','Change','Snapshot','Current']} rows={paths.map(path=>{const old=prior.find(f=>f.path===path),now=current.find(f=>f.path===path);const change=!old?'Added':!now?'Removed':old.identity===now.identity&&old.size===now.size?'Unchanged':'Modified';return {key:path,cells:[path,change,old?.identity??'—',now?.identity??'—']}})}/></>;
  }else if(kind==='New file rule'||kind==='Import ignore rules'||kind==='Preview file policy'){
    const scopeOptions:[string,string][]=[['global','Global'],...state.vaults.map(v=>[v.id,'Vault · '+v.name] as [string,string]),...state.spaces.map(w=>[w.id,'Workspace · '+w.name] as [string,string]),...state.projects.map(a=>[a.id,'Project · '+a.name] as [string,string])];
    if(kind==='Preview file policy'){
      const path=get('path',files[0]?.path??'.env');
      const rule=matchingRule(path,p?scopeFor(state,p):['global'],state.rules);
      body=<>{input('path','Relative path','',path)}<p>Effective policy · <b>{rule?.policy??'Managed'}</b></p><p>{rule?'Matched '+rule.pattern+' at '+(scopeOptions.find(([a])=>a===rule.scope)?.[1]??rule.scope):'Uses default policy.'}</p></>;
    }else{
      body=<>{choose('scope','Scope',scopeOptions,p?.id??'global')}{kind==='Import ignore rules'?<Field label="Paste ignore patterns"><textarea required value={get('pattern')} onChange={e=>set('pattern',e.target.value)} placeholder={'node_modules/**\n*.tmp'}/></Field>:input('pattern','Path pattern','**/.env')}{choose('policy','File policy',['Managed','Local Only','Disposable','Backup Only','Protected'],'Local Only')}</>;
      apply=()=>{const patterns=get('pattern').split(/\n/).map(x=>x.trim()).filter(x=>x&&!x.startsWith('#'));commit(x=>({...x,rules:[...x.rules,...patterns.map(pattern=>({id:id(),scope:get('scope',p?.id??'global'),pattern,policy:get('policy','Local Only') as FilePolicy}))]}),patterns.length+' file rules saved')};
    }
  }else if(kind==='New encoding profile'){
    body=<>{input('name','Profile name')}{choose('codec','Codec',['ZSTD','LZ4','RAW','ZSTD + Bitshuffle'],'ZSTD')}{input('level','Compression level','','3')}{choose('chunk','Chunking',['Fixed · 8 MiB','Fixed · 16 MiB','FastCDC · 8 MiB'],'Fixed · 8 MiB')}<label className="check"><input type="checkbox" checked={!checked} onChange={e=>setChecked(!e.target.checked)}/> Allow RAW fallback</label></>;
    apply=()=>commit(x=>({...x,profiles:[...x.profiles,{id:id(),name:get('name'),codec:get('codec','ZSTD'),level:Number(get('level','3'))||0,chunk:get('chunk','Fixed · 8 MiB'),raw:!checked,decoder:get('codec')==='ZSTD + Bitshuffle'?'Tensor Codec 1.0':get('codec','ZSTD')+' / RAW'}]}),'Immutable profile defined');
  }else if(kind==='Soft Disconnect'&&p){
    body=<><p>Future revisions use the primary domain only. Historical dependencies remain visible until a verified hard disconnect finishes.</p>{planCheck}</>;
    disabled=!checked;submit='Disconnect future routing';apply=()=>commit(changeProject(a=>({...a,routing:[]})),'Routing disabled for future writes');
  }else if(['Enable extension','Disable extension'].includes(kind)){
    const plugin=state.plugins.find(x=>x.id===snap?.id);
    const depend=plugin?.type==='Storage format'&&state.snapshots.some(r=>state.profiles.find(profile=>profile.id===r.profile)?.decoder===plugin?.name);
    body=<p>{depend&&kind==='Disable extension'?'This decoder is referenced by retained revisions. Migrate those revisions before removing the extension.':snap?.name+' · update demo capability.'}</p>;
    disabled=!!depend&&kind==='Disable extension';submit=kind;
    apply=()=>commit(x=>({...x,plugins:x.plugins.map(y=>y.id===snap?.id?{...y,status:kind==='Enable extension'?'Enabled':'Available'}:y)}),kind+' · '+snap?.name);
  }else if(kind==='Add member'||kind==='Link device'){
    body=<>{input('name',kind==='Add member'?'Member name':'Device name')}{kind==='Add member'&&choose('role','Vault role',['Reader','Writer'],'Reader')}</>;
    apply=()=>commit(x=>kind==='Add member'?{...x,members:[...x.members,{name:get('name'),role:get('role','Reader')}]}:{...x,devices:[...x.devices,{name:get('name'),status:'Offline',base:'Unbound'}]},kind+' · '+get('name'));
  }else if(kind==='Reset sample data'){
    body=<p>Restore the original workspaces, settings and demo journal in this browser.</p>;
    submit='Reset demo';apply=()=>{update(()=>seed);close();flash('Sample data reset.');openProject('cyber','steam')};
  }else if(kind==='Operation details'){
    body=<Table cols={['Event','Details']} rows={state.log.slice(0,8).map((l,i)=>({key:String(i),cells:[l.event,l.detail]}))}/>;
  }else if(kind==='Steam depot inventory'){
    body=<Table cols={['Component','Lifecycle','Policy']} rows={[['Windows depot','Build 2.34','Managed'],['Linux / Proton prefix','Separate local lifecycle','Local Only'],['Workshop and mods','Per-project selection','Managed'],['Save data','Separate path and Cloud status','Protected'],['Shader cache','Rebuilt on launch','Disposable']].map(r=>({key:r[0],cells:r}))}/>;
  }else if(['Retention dry run','Cache cleanup plan','GC dry run','Repack plan'].includes(kind)){
    const eligible=state.projects.filter(a=>!a.pinned&&!a.inUse&&a.sync==='Synchron'&&a.availability==='Lokal');
    body=<><Badge tone="ok">Dry run</Badge><p>{kind==='Cache cleanup plan'?'LRU candidates exclude pinned, dirty and in-use projects. Backend eviction checks run before release.':'Protected snapshots, active bases and published heads remain reachable.'}</p><Table cols={['Candidate','Details']} rows={kind==='Cache cleanup plan'?eligible.map(a=>({key:a.id,cells:[a.name,formatSize(a.size)]})):state.snapshots.filter(r=>!r.pinned&&state.projects.find(q=>q.id===r.project)?.revision!==r.revision).map(r=>({key:r.id,cells:[r.name,'r'+r.revision+' · review retention']}))} empty="No eligible candidates."/></>;
    submit='Record plan';apply=()=>enqueue({project:undefined,detail:'Read-only plan · no data changed'});
  }else{
    body=<><p>{snap?.name??p?.name??'Demo workspace'} · {kind}</p><div className="callout">{kind==='Scrub integrity'?'Read pack payloads and validate hashes, decoded lengths and index references.':kind.includes('index')?'Check the published generation and metadata without transferring pack payloads.':'Run the operation against sample data and record its outcome in the journal.'}</div>{failure}</>;
    submit='Run simulation';apply=()=>enqueue(kind==='Run benchmark'?{detail:(state.settings.benchmark??'Cold index')+' · '+(state.settings.dataset??'2 MiB fixture')+(state.settings.benchmark==='Full scrub'?' · payload verified':' · 0 B payload · 1.0 KiB index')}:{});
  }
  return <Dialog title={kind} description={description} onClose={close} onSubmit={apply} submit={submit} disabled={disabled}>{body}</Dialog>;
}
