import {useEffect,useState} from 'react';
import {createRoot} from 'react-dom/client';
import {ActionDialog,type Request} from './actions';
import {Section} from './sections';
import {StorageOverview,Workbench} from './workbench';
import {Icon} from './ui';
import {event,readState,storageKey,tick} from './state';
import {type Job,type Project,type Snapshot,id} from './model';
import {vaultMark} from './ui';
import './style.css';
const nav=[
  ['workspace','Workspaces','workspace'],['jobs','Operations','play'],['snapshots','Snapshots','layers'],
  ['storage','Storage','vault'],['policies','Policies','guard'],['integrations','Integrations','plugin'],
  ['settings','Settings','settings']
];
const utilities=[['dashboard','Dashboard','home'],['server','Server & Devices','server'],['maintenance','Diagnostics','chart']];
function App(){
  const [s,setState]=useState(readState);
  const [route,go]=useState('workspace');
  const [space,setSpace]=useState('steam');
  const [project,setProject]=useState('cyber');
  const [dialog,setDialog]=useState<(Request&{key:string})|null>(null);
  const [message,setMessage]=useState('');
  const [menu,setMenu]=useState(false);
  useEffect(()=>{try{localStorage.setItem(storageKey,JSON.stringify(s))}catch{}},[s]);
  useEffect(()=>{const timer=window.setInterval(()=>setState(prev=>{
    if(prev.jobs.some(j=>j.status==='Läuft'))return tick(prev);
    const next=[...prev.jobs].reverse().find(j=>j.status==='Wartet');
    return next?{...prev,jobs:prev.jobs.map(j=>j.id===next.id?{...j,status:'Läuft'}:j)}:prev;
  }),640);return()=>window.clearInterval(timer)},[]);
  useEffect(()=>{if(!message)return;const t=window.setTimeout(()=>setMessage(''),4500);return()=>window.clearTimeout(t)},[message]);
  useEffect(()=>{const search=(e:KeyboardEvent)=>{if((e.ctrlKey||e.metaKey)&&e.key.toLowerCase()==='f'&&route==='workspace'&&!dialog){e.preventDefault();document.getElementById('project-search')?.focus()}};window.addEventListener('keydown',search);return()=>window.removeEventListener('keydown',search)},[route,dialog]);
  const selected=s.projects.find(p=>p.id===project);
  const running=s.jobs.filter(j=>['Läuft','Wartet'].includes(j.status)).length;
  const conflicts=s.conflicts.filter(c=>!c.resolved).length;
  const navigate=(r:string)=>{if(r==='workspace'&&space!=='all'&&selected?.space!==space)setProject(s.projects.find(p=>p.space===space)?.id??'');go(r);setMenu(false)};
  const selectSpace=(w:string)=>{setSpace(w);setProject(s.projects.find(p=>w==='all'||p.space===w)?.id??'')};
  const openProject=(p:string,w:string)=>{setSpace(w);setProject(p);go('workspace')};
  const action=(kind:string,p?:Project,snapshot?:Snapshot)=>setDialog({kind,p:p?.id,s:snapshot,key:id()});
  const queue=(payload:Omit<Job,'id'|'status'|'progress'>)=>{
    if(s.jobs.some(j=>j.project&&j.project===payload.project&&['Läuft','Wartet'].includes(j.status))){setMessage('This project already has a queued operation.');return}
    const job:Job={...payload,id:id(),progress:0,status:'Wartet'};
    setState(x=>event({...x,jobs:[job,...x.jobs]},job.kind,'Queued · '+job.target));
    setMessage(job.kind+' queued');go('jobs');
  };
  const jobAction=(job:Job,decision:string)=>{
    setState(x=>event({...x,jobs:x.jobs.map(j=>j.id===job.id?{...j,status:decision==='Pause'?'Pausiert':decision==='Cancel'?'Abgebrochen':'Wartet',scenario:decision==='Recover'?'Normal':j.scenario,detail:decision==='Recover'?'Journal reopened · retry with verified staging':j.detail}:j)},decision,job.target));
    setMessage(decision+' · '+job.target);
  };
  const light=s.settings.theme!=='Dark';
  return <div className={'app '+(light?'light':'dark')}>
    <header className="titlebar"><button className="window-icon nav-trigger" aria-label="Toggle navigation" onClick={()=>setMenu(!menu)}><Icon name="menu"/></button><img className="title-mark" src={vaultMark} alt=""/><span>Universal Vault — Vault Workbench</span><div className="window-actions"><span className="demo-label">DEMO</span><button className="window-icon" aria-label={light?'Use dark theme':'Use light theme'} title={light?'Use dark theme':'Use light theme'} onClick={()=>setState(x=>({...x,settings:{...x.settings,theme:light?'Dark':'Light'}}))}><Icon name={light?'moon':'sun'}/></button><button className="window-icon" aria-label="Open dashboard" title="Open dashboard" onClick={()=>navigate('dashboard')}><Icon name="home"/></button></div></header>
    <div className="shell">
      <aside className={'sidebar '+(menu?'mobile-open':'')}><button className="brand text-button" onClick={()=>navigate('dashboard')}><img className="brand-mark" src={vaultMark} alt=""/><span><strong>Universal Vault</strong><small>Vault Workbench</small></span></button>
      <nav aria-label="Main navigation">{[...nav,...utilities].map(([key,label,icon],i)=><button key={key} className={'nav-link '+(i===nav.length?'nav-divider':'')} onClick={()=>navigate(key)} aria-current={route===key?'page':undefined}><Icon name={icon} size={22}/><span>{label}</span>{key==='jobs'&&running>0&&<b className="nav-count">{running}</b>}{key==='policies'&&conflicts>0&&<i className="nav-alert" aria-label={conflicts+' open conflicts'}/>}</button>)}</nav>
      <div className="sidebar-bottom"><button className="text-button service" onClick={()=>navigate('maintenance')}><i/><span>Vault Service<small>Running</small></span></button><div className="sidebar-version">v1.4.0 · Demo<br/>03 December 2026</div></div></aside>
      <main className="main"><StorageOverview vaults={s.vaults} go={()=>navigate('dashboard')}/>{route==='workspace'?<Workbench spaces={s.spaces} projects={s.projects} profiles={s.profiles} snapshots={s.snapshots} jobs={s.jobs} files={s.files} rules={s.rules} space={space} project={project} setSpace={selectSpace} select={setProject} action={action} pin={p=>{setState(x=>({...x,projects:x.projects.map(a=>a.id===p.id?{...a,pinned:!a.pinned}:a)}));setMessage(p.pinned?'Working copy unpinned':'Working copy pinned')}} go={navigate}/>:<Section key={route} route={route} s={s} project={selected} pick={setProject} go={navigate} action={action} update={setState} jobAction={jobAction} flash={setMessage}/>}</main>
    </div>
    {dialog&&<ActionDialog key={dialog.key} request={dialog} state={s} space={space} close={()=>setDialog(null)} update={setState} queue={queue} openProject={openProject} flash={setMessage} open={action}/>}
    <div aria-live="polite" className={message?'toast':'toast hidden'}><Icon name="info"/>{message}</div>
  </div>;
}
createRoot(document.getElementById('root')!).render(<App/>);
