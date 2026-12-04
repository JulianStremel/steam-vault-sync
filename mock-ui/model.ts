export type Availability = 'Lokal' | 'Teilweise' | 'Im Vault';
export type Sync = 'Synchron' | 'Geändert' | 'Konflikt';
export type Project = { id:string; name:string; space:string; kind:string; size:number; availability:Availability; sync:Sync; pinned:boolean; inUse:boolean; revision:number; lastSync?:string; profile:string; routing?:string[]; path:string };
export type Vault = { id:string; name:string; type:string; path:string; used:number; capacity:number; online:boolean; qualified:boolean };
export type Space = { id:string; name:string; kind:string; vault:string; root:string; limit:number; routing:string[] };
export type Snapshot = {id:string; project:string; name:string; revision:number; date:string; pinned:boolean; profile:string; files?:RevisionFile[]};
export type RevisionFile={path:string;size:number;identity:string};
export type FilePolicy = 'Managed' | 'Local Only' | 'Disposable' | 'Backup Only' | 'Protected';
export type Rule = {id:string; scope:string; pattern:string; policy:FilePolicy};
export type Profile = {id:string; name:string; codec:string; level:number; chunk:string; raw:boolean; decoder:string};
export type Job = {id:string; kind:string; target:string; project?:string; detail:string; progress:number; status:'Wartet'|'Läuft'|'Pausiert'|'Fehler'|'Fertig'|'Abgebrochen'; scenario?:string; profile?:string; files?:string[]; revision?:number; choice?:string; label?:string };
export type Fault = {id:string; project:string; path:string; base:string; local:string; remote:string; reason:string; resolved?:string};
export type DemoFile = {path:string; size:number; local:boolean; archived:boolean; version?:number};
export const initialVaults:Vault[] = [
  {id:'nas',name:'Atlas NAS',type:'SMB / UNC',path:'\\\\atlas-nas\\vault',used:2840,capacity:8000,online:true,qualified:false},
  {id:'ssd',name:'Local Vault',type:'Lokal',path:'E:\\UniversalVault',used:642,capacity:2000,online:true,qualified:true},
  {id:'server',name:'Studio Vault',type:'Vault Server',path:'https://vault.example.invalid',used:394,capacity:4000,online:false,qualified:false}
];
export const initialSpaces:Space[] = [
  {id:'steam',name:'Steam Library',kind:'Steam',vault:'nas',root:'D:\\SteamLibrary',limit:350,routing:[]},
  {id:'dev',name:'Development',kind:'Git / IDE',vault:'ssd',root:'D:\\Development',limit:90,routing:['archive']},
  {id:'ai',name:'AI Models',kind:'Safetensors / GGUF',vault:'nas',root:'D:\\Models',limit:220,routing:[]},
  {id:'backup',name:'Backups',kind:'Backup Only',vault:'nas',root:'D:\\Backup',limit:50,routing:[]}
];
export const initialProjects:Project[] = [
  {id:'cyber',name:'Cyberpunk 2077',space:'steam',kind:'Steam',size:86.4,availability:'Lokal',sync:'Synchron',pinned:true,inUse:false,revision:18,profile:'fast',path:'steamapps/common/Cyberpunk 2077'},
  {id:'bg3',name:"Baldur’s Gate 3",space:'steam',kind:'Steam',size:142.8,availability:'Im Vault',sync:'Synchron',pinned:false,inUse:false,revision:12,profile:'fast',path:'steamapps/common/Baldurs Gate 3'},
  {id:'engine',name:'Vault Engine',space:'dev',kind:'Git / IDE',size:12.6,availability:'Lokal',sync:'Geändert',pinned:false,inUse:false,revision:24,profile:'archive',path:'vault-engine'},
  {id:'llama',name:'Llama 3.1 · 70B',space:'ai',kind:'Safetensors',size:132.1,availability:'Teilweise',sync:'Synchron',pinned:false,inUse:false,revision:7,profile:'tensor',path:'llama-3.1-70b'},
  {id:'photo',name:'Studio Archive',space:'backup',kind:'Backup Only',size:403.5,availability:'Lokal',sync:'Konflikt',pinned:false,inUse:false,revision:33,profile:'archive',path:'studio-archive'}
];
export const initialProfiles:Profile[] = [
  {id:'fast',name:'ZSTD Fast',codec:'ZSTD',level:1,chunk:'Fest · 8 MiB',raw:true,decoder:'ZSTD / RAW'},
  {id:'archive',name:'ZSTD Archive',codec:'ZSTD',level:9,chunk:'Fest · 8 MiB',raw:true,decoder:'ZSTD / RAW'},
  {id:'tensor',name:'Tensor Lossless',codec:'ZSTD + Bitshuffle',level:3,chunk:'Fest · 16 MiB',raw:true,decoder:'Tensor Codec 1.0'}
];
export const initialSnapshots:Snapshot[] = initialProjects.flatMap(p=>[
  {id:p.id+'-current',project:p.id,name:'Letzter Sync',revision:p.revision,date:'03.12.2026 · 14:32',pinned:false,profile:p.profile},
  {id:p.id+'-old',project:p.id,name:p.id==='engine'?'Vor Index-Refactor':'November-Stand',revision:p.revision-1,date:'27.11.2026 · 10:14',pinned:true,profile:p.profile}
]);
export const initialRules:Rule[] = [
  {id:'global-env',scope:'global',pattern:'**/.env',policy:'Local Only'},
  {id:'steam-shader',scope:'steam',pattern:'**/shadercache/**',policy:'Disposable'},
  {id:'steam-saves',scope:'steam',pattern:'**/saves/**',policy:'Protected'},
  {id:'dev-lock',scope:'dev',pattern:'**/Cargo.lock',policy:'Protected'},
  {id:'dev-target',scope:'dev',pattern:'**/target/**',policy:'Disposable'},
  {id:'backup-all',scope:'backup',pattern:'**',policy:'Backup Only'}
];
export const initialFaults:Fault[] = [{id:'photo-conflict',project:'photo',path:'catalog/index.json',base:'BLAKE3 · f5a1c9b2',local:'BLAKE3 · b1e88ca9 · lokal bearbeitet',remote:'BLAKE3 · 627e2ba5 · auf dem NAS bearbeitet',reason:'Beide Seiten haben denselben Pfad seit der Basisrevision geändert.'}];
export const initialJobs:Job[] = [
  {id:'seed-index',kind:'Index aktualisieren',target:'Atlas NAS',detail:'Domain-Generation 42 · nur Metadaten',status:'Fertig',progress:100},
  {id:'seed-backup',kind:'Synchronisieren',project:'photo',target:'Studio Archive',detail:'Verbindung während der Veröffentlichung unterbrochen',status:'Fehler',progress:47,scenario:'Netzwerkabbruch'}
];
export const demoFiles:Record<string,DemoFile[]> = {
  cyber:[{path:'archive/pc/content/basegame.archive',size:80.1,local:true,archived:true},{path:'bin/x64/Cyberpunk2077.exe',size:0.14,local:true,archived:true},{path:'saves/manual-01.dat',size:0.02,local:true,archived:true},{path:'shadercache/compiled.bin',size:6.14,local:true,archived:false}],
  bg3:[{path:'Data/Shared.pak',size:129,local:false,archived:true},{path:'Data/Localization.pak',size:13.8,local:false,archived:true}],
  engine:[{path:'Cargo.lock',size:0.001,local:true,archived:true},{path:'src/lib.rs',size:0.004,local:true,archived:true},{path:'target/dev-cache.bin',size:12.5,local:true,archived:false},{path:'.env',size:0.001,local:true,archived:false}],
  llama:[{path:'model-00001-of-00012.safetensors',size:11.2,local:true,archived:true},{path:'model-00002-of-00012.safetensors',size:11.2,local:false,archived:true},{path:'model-00003-bis-00012.safetensors',size:109.7,local:false,archived:true},{path:'config.json',size:0.001,local:true,archived:true}],
  photo:[{path:'catalog/index.json',size:0.002,local:true,archived:true},{path:'2026/RAW-Archiv.tar',size:403.5,local:true,archived:true}]
};
export const formatSize=(n:number)=>n>=1000?new Intl.NumberFormat('en-US',{maximumFractionDigits:2}).format(n/1000)+' TB':n>0&&n<1?new Intl.NumberFormat('en-US',{maximumFractionDigits:1}).format(n*1000)+' MB':new Intl.NumberFormat('en-US',{maximumFractionDigits:1}).format(n)+' GB';
export function revisionFiles(files:DemoFile[]):RevisionFile[]{return files.filter(f=>f.archived).map(f=>({path:f.path,size:f.size,identity:'v'+(f.version??1)}))}
export const stamp=()=>new Intl.DateTimeFormat('de-DE',{timeZone:'Europe/Berlin',dateStyle:'short',timeStyle:'short'}).format(new Date());
export const id=()=>crypto.randomUUID();
export function matchingRule(path:string, scopes:string[], rules:Rule[]) {
  return scopes.flatMap(scope=>rules.filter(r=>r.scope===scope)).filter(r=>{
    const token=r.pattern.replace(/^\*\*\//,'').replace(/\/\*\*$/,'');
    if(r.pattern==='**') return true;
    if(r.pattern.endsWith('/**')) return path.startsWith(token+'/') || path.includes('/'+token+'/');
    const escaped=token.split('*').map(part=>part.replace(/[|\\{}()[\]^$+?.]/g,'\\$&')).join('[^/]*');
    return new RegExp('(^|/)'+escaped+'$','i').test(path);
  }).at(-1);
}
