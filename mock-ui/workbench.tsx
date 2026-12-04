import {useState} from 'react';
import {Badge,Button,Icon,Meter,Select,Table} from './ui';
import {formatSize,type Job,type Profile,type Project,type Snapshot,type Space,type Vault,type DemoFile,type Rule,matchingRule} from './model';
export const availability = {'Lokal':'Local','Teilweise':'Partial','Im Vault':'Vault Only'};
export const syncStatus = {'Synchron':'In Sync','Geändert':'Local Changes','Konflikt':'Conflict'};
export const jobStatus = {'Wartet':'Queued','Läuft':'Running','Pausiert':'Paused','Fehler':'Failed','Fertig':'Complete','Abgebrochen':'Cancelled'};
export const jobTone=(s:string)=>s==='Fertig'?'ok':s==='Fehler'?'danger':s==='Läuft'?'blue':s==='Pausiert'?'warn':'neutral';
export function StorageOverview({go,vaults}:{go:()=>void;vaults:Vault[]}){
  const used=3.51+vaults.filter(v=>!['nas','ssd','server'].includes(v.id)).reduce((n,v)=>n+v.used/1000,0);
  return <section className="storage-overview" aria-label="Storage Overview">
    <button className="text-button summary-title" onClick={go}>Storage Overview <Icon name="info"/></button>
    <div className="summary-cell"><Icon name="drive" size={36}/><div>Local (NVMe)<span><b>1.42 TB</b> / 2.00 TB (71.0%)</span></div><Meter value={72}/></div>
    <div className="summary-cell"><Icon name="database" size={36}/><div>Vault (Encoded, ZSTD-1)<span><b>{used.toFixed(2)} TB</b> (logical 5.97 TB)</span></div><Meter value={92} tone="teal"/></div>
    <div className="summary-cell"><Icon name="savings" size={36}/><div>Dedup Savings<span><b>2.46 TB</b> (41.2%)</span></div><Meter value={48} tone="green"/></div>
  </section>;
}
type Props = {spaces:Space[];projects:Project[];profiles:Profile[];snapshots:Snapshot[];jobs:Job[];files:Record<string,DemoFile[]>;rules:Rule[];space:string;project:string;setSpace:(s:string)=>void;select:(p:string)=>void;action:(kind:string,p?:Project,s?:Snapshot)=>void;pin:(p:Project)=>void;go:(r:string)=>void};
export function Workbench({spaces,projects,profiles,snapshots,jobs,files,rules,space,project,setSpace,select,action,pin,go}:Props){
  const [tab,setTab]=useState('Details');
  const [query,setQuery]=useState('');
  const [status,setStatus]=useState('');
  const [available,setAvailable]=useState('');
  const [columns,setColumns]=useState(['Local Size','Vault Size']);
  const [sort,setSort]=useState('');
  const [descending,setDescending]=useState(false);
  const scope=spaces.find(s=>s.id===space);
  const p=projects.find(item=>item.id===project);
  const list=projects.filter(item=>(space==='all'||item.space===space)&&item.name.toLowerCase().includes(query.toLowerCase())&&(!status||item.sync===status)&&(!available||item.availability===available));
  if(sort)list.sort((a,b)=>(sort==='Project'?a.name.localeCompare(b.name):sort==='Availability'?a.availability.localeCompare(b.availability):sort==='Sync Status'?a.sync.localeCompare(b.sync):a.size-b.size)*(descending?-1:1));
  const history=snapshots.filter(s=>s.project===p?.id);
  const latestSnapshot=history.find(s=>s.name!=='Letzter Sync')??history[0];
  const toggleSort=(name:string)=>{setDescending(sort===name?!descending:false);setSort(name)};
  const column=(name:string)=><button className="text-button sort" onClick={()=>toggleSort(name)}>{name}<Icon name="down" size={10}/></button>;
  const useJob=(id:string)=>jobs.find(j=>j.project===id&&['Läuft','Pausiert','Wartet'].includes(j.status));
  const selectProject=(id:string)=>{select(id);setTab('Details')};
  const chooseSpace=(id:string)=>{setSpace(id);setQuery('');setAvailable('');setStatus('');setTab('Details')};
  return <>
    <div className="breadcrumb"><button className="text-button" aria-label="Dashboard" onClick={()=>go('dashboard')}><Icon name="home"/></button><Icon name="arrow" size={11}/><button className="text-button" onClick={()=>chooseSpace('all')}>Workspaces</button><Icon name="arrow" size={11}/><b>{scope?.name??'All workspaces'}</b></div>
    <div className="workspace-heading"><div className="workspace-title"><Icon name="workspace" size={35}/><div><div className="inline"><h1>{scope?.name??'All workspaces'}</h1><details className="dropdown workspace-picker"><summary aria-label="Switch workspace"><Icon name="down" size={12}/></summary><div>{[['all','All workspaces'],...spaces.map(s=>[s.id,s.name])].map(([key,name])=><button key={key} onClick={e=>{chooseSpace(key);e.currentTarget.closest('details')?.removeAttribute('open')}}>{name}</button>)}</div></details><Badge tone="ok">Active</Badge></div><p>{space==='steam'?'Game projects, mods, tools and large assets':scope?.root??'Projects across all registered roots'} <span className="dot-text">·</span> {projects.filter(x=>space==='all'||x.space===space).length} projects</p></div></div>
    <div className="actions"><details className="dropdown"><summary className="button"><Icon name="down" size={12}/> Workspace Actions <Icon name="down" size={11}/></summary><div>{['Discover projects','Register workspace','Workspace settings','Add vault'].map(a=><button key={a} onClick={e=>{action(a);e.currentTarget.closest('details')?.removeAttribute('open')}}>{a}</button>)}</div></details><Button icon="plus" variant="primary" onClick={()=>action('New Project')}>New Project</Button></div></div>
    <div className="split"><section className="project-list" aria-label="Projects"><div className="project-toolbar"><label className="search"><Icon name="search"/><input id="project-search" type="search" placeholder="Search projects (Ctrl+F)..." value={query} onChange={e=>setQuery(e.target.value)}/></label>
    <Select label="Availability" value={available} onChange={setAvailable} options={ [['','Availability'],...Object.entries(availability)] }/><Select label="Sync Status" value={status} onChange={setStatus} options={ [['','Sync Status'],...Object.entries(syncStatus)] }/>
    <details className="dropdown"><summary className="button"><Icon name="layers" size={14}/> Columns <Icon name="down" size={11}/></summary><div>{['Local Size','Vault Size'].map(c=><label key={c}><input type="checkbox" checked={columns.includes(c)} onChange={e=>setColumns(e.target.checked?[...columns,c]:columns.filter(x=>x!==c))}/>{c}</label>)}</div></details></div>
    <div className="project-table"><table><thead><tr>{['Project','Availability','Sync Status',...['Local Size','Vault Size'].filter(c=>columns.includes(c))].map(c=><th key={c}>{column(c)}</th>)}<th>Pin</th></tr></thead><tbody>{list.map(item=>{const job=useJob(item.id);return <tr key={item.id} className={p?.id===item.id?'selected':''} onClick={()=>selectProject(item.id)}><td><button className="text-button project-link" onClick={e=>{e.stopPropagation();selectProject(item.id)}}><span className="project-icon"><Icon name={item.kind==='Steam'?'game':item.kind==='Safetensors'?'profile':'project'} size={21}/></span><span><strong>{item.name}</strong><small>{item.kind==='Steam'?'Game':item.kind} · {item.id==='cyber'?'v2.34':item.id==='elden'?'v1.16':item.id==='bg3'?'v4.1.1':'r'+item.revision}</small></span></button></td><td><Badge tone={item.availability==='Lokal'?'ok':item.availability==='Teilweise'?'blue':'neutral'}>{availability[item.availability]}</Badge></td><td>{job?<span className="blue-text"><Icon name="sync"/> {job.status==='Läuft'&&job.kind==='Sync'?'Syncing':jobStatus[job.status]} ({job.progress}%)</span>:<span className={'sync-label '+(item.sync==='Synchron'?(item.availability==='Im Vault'?'':'green-text'):item.sync==='Konflikt'?'red-text':'amber-text')}><Icon name={item.sync==='Synchron'?'check':item.sync==='Konflikt'?'conflict':'sync'}/> {item.sync==='Synchron'&&item.availability==='Im Vault'?'Up to Date':syncStatus[item.sync]}</span>}</td>{columns.includes('Local Size')&&<td>{item.availability==='Im Vault'?'—':formatSize(item.size*(item.availability==='Teilweise'?.25:1))}</td>}{columns.includes('Vault Size')&&<td>{formatSize(item.id==='cyber'?42.1:item.id==='elden'?33.5:item.id==='bg3'?137.9:item.id==='blender'?231.8:item.id==='aiassets'?1060:item.size*.62)}</td>}<td><button className={'icon-button '+(item.pinned?'blue-text':'')} aria-label={(item.pinned?'Unpin ':'Pin ')+item.name} aria-pressed={item.pinned} onClick={e=>{e.stopPropagation();pin(item)}}><Icon name="pin"/></button></td></tr>})}</tbody></table>{list.length===0&&<div className="empty">No projects match these filters. <Button onClick={()=>{setStatus('');setAvailable('');setQuery('')}}>Clear filters</Button></div>}</div>
    <footer className="list-footer">{list.length} projects <span>·</span> {list.filter(x=>x.availability==='Lokal'&&!useJob(x.id)).length} local <span>·</span> {list.filter(x=>x.availability==='Im Vault').length} vault only <span>·</span> {list.filter(x=>useJob(x.id)).length} syncing</footer></section>
    <aside className="inspector" aria-label="Project inspector">{p?<><div className="inspector-heading"><span className="project-icon"><Icon name={p.kind==='Steam'?'game':'project'} size={28}/></span><div><h2>{p.name}</h2><p>{p.kind==='Steam'?'Game project':p.kind}</p></div><details className="dropdown inspector-menu"><summary className="icon-button" aria-label="Project actions">⋮</summary><div>{['Project settings','Edit paths','Browse files','Simulate local edit','Simulate conflict','Simulate lock'].map(x=><button key={x} onClick={e=>{if(x==='Browse files')setTab('Files');else action(x,p);e.currentTarget.closest('details')?.removeAttribute('open')}}>{x}</button>)}</div></details></div>
    <div className="tabs inspector-tabs">{['Details','Snapshots','History','Operations'].map(t=><button key={t} onClick={()=>setTab(t)} aria-pressed={tab===t}>{t}</button>)}</div>
    {tab==='Details'&&<><div className="inspector-actions"><div className="hydrate-line"><Button icon="download" variant="primary" onClick={()=>action('Hydrate',p)}>Hydrate</Button><details className="dropdown"><summary aria-label="Hydrate options" className="button primary"><Icon name="down" size={12}/></summary><div><button onClick={()=>action('Hydrate selected files',p)}>Hydrate selected files</button><button onClick={()=>action('Restore',p,history.at(-1))}>Restore a revision</button></div></details></div><div className="triple"><Button icon="sync" onClick={()=>action('Sync',p)}>Sync</Button><Button icon={p.inUse?'pause':'play'} onClick={()=>action(p.inUse?'Stop application':'Launch',p)}>{p.inUse?'Stop':'Launch'}</Button><Button icon="upload" onClick={()=>action('Evict',p)}>Evict</Button></div></div>
    <dl className="metadata">{[
      ['Base Revision',<span>r{p.revision.toLocaleString('en-US')} <Icon name="info" size={13}/></span>],
      ['Encoding Profile',<span><Icon name="guard" size={13}/> {profiles.find(a=>a.id===p.profile)?.name} ({(p.routing??spaces.find(s=>s.id===p.space)?.routing??[]).length?'Routing':'Strict'})</span>],
      ['Local Path',<span className="local-path"><Icon name="workspace" size={13}/> {[spaces.find(s=>s.id===p.space)?.root,p.path].filter(Boolean).join('\\')}</span>],
      ['Remote Revision',<span>r{p.revision.toLocaleString('en-US')} <Badge tone={p.sync==='Synchron'?'ok':p.sync==='Konflikt'?'danger':'warn'}>{syncStatus[p.sync]}</Badge></span>],
      ['Availability',<Badge tone={p.availability==='Lokal'?'ok':'neutral'}>{availability[p.availability]}</Badge>],
      ['Local Size',p.availability==='Im Vault'?'—':formatSize(p.size*(p.availability==='Teilweise'?.25:1))],
      ['Vault Size (Encoded)',formatSize(p.id==='cyber'?42.1:p.size*.62)],
      ['Dedup Savings',<span className="green-text"><Icon name="layers" size={13}/> {formatSize(p.id==='cyber'?34.3:p.size*.38)}</span>],
      ['Last Sync',p.lastSync??'03 Dec 2026, 14:27'],
      ['Last Snapshot',latestSnapshot?<button className="text-button" onClick={()=>setTab('Snapshots')}>r{latestSnapshot.revision.toLocaleString('en-US')} · {latestSnapshot.date}</button>:'—'],
      ...(p.inUse?[['Usage',<Badge tone="warn">Application in use</Badge>]]:[])
    ].map(([label,value])=><div key={String(label)}><dt>{label}</dt><dd>{value}</dd></div>)}</dl></>}
    {(tab==='Snapshots'||tab==='History')&&<div className="inspector-section"><div className="actions"><Button icon="plus" onClick={()=>action('New snapshot',p)}>New snapshot</Button><Button onClick={()=>go('snapshots')}>All snapshots</Button></div>{history.map(s=><div className="compact-row" key={s.id}><div><b>{s.name}</b><small>r{s.revision} · {s.date}</small></div><Button onClick={()=>action(tab==='History'?'Compare revision':'Restore',p,s)}>{tab==='History'?'Compare':'Restore'}</Button></div>)}{!history.length&&<p>No snapshots yet.</p>}</div>}
    {tab==='Operations'&&<div className="inspector-section"><Button onClick={()=>go('jobs')}>View all operations</Button>{jobs.filter(j=>j.project===p.id).map(j=><div className="compact-row" key={j.id}><div><b>{j.kind}</b><small>{j.detail}</small></div><Badge tone={jobTone(j.status)}>{jobStatus[j.status]}</Badge></div>)}</div>}
    {tab==='Files'&&<div className="inspector-section"><Button icon="download" onClick={()=>action('Hydrate selected files',p)}>Hydrate selected files</Button><Table cols={['Path','State','Policy']} rows={(files[p.id]??[]).map(f=>({key:f.path,cells:[f.path,f.local?'Local':f.archived?'Vault only':'Unavailable',matchingRule(f.path,['global',spaces.find(s=>s.id===p.space)?.vault??'',p.space,p.id],rules)?.policy??'Managed']}))} empty="No files inventoried."/></div>}
    </>:<div className="empty">Select a project to inspect its working copy.</div>}</aside>
    </div>
  </>;
}
