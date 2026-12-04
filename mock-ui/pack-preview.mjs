import {readFile,writeFile} from 'node:fs/promises';

const html=new URL('./dist/index.html',import.meta.url);
const document=await readFile(html,'utf8');
const script=document.match(/<script\b[^>]*\bsrc="([^"]+)"[^>]*><\/script>/);
const stylesheet=document.match(/<link\b[^>]*rel="stylesheet"[^>]*href="([^"]+)"[^>]*>/);
if(!script||!stylesheet)throw new Error('Expected the Vite JS and CSS entries in dist/index.html.');

const asset=(url)=>new URL('.'+url,html);
const [javascript,css]=await Promise.all([readFile(asset(script[1]),'utf8'),readFile(asset(stylesheet[1]),'utf8')]);
const standalone=document
  .replace(script[0],()=>'<script type="module">'+javascript.replace(/<\/script/gi,'<\\/script')+'</script>')
  .replace(stylesheet[0],()=>'<style>'+css+'</style>');
await writeFile(new URL('./dist/Universal-Vault.html',import.meta.url),standalone);
