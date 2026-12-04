# Universal Vault Workbench

Interactive Design 1 prototype. Open `dist/Universal-Vault.html` in a browser after building, or use the local development preview.

```powershell
npm ci
npm run dev -- --port 4173
npm run build
```

The mock uses React and TypeScript with browser-local sample data. `state.ts` defines the operation queue, preflight checks, revision changes and recovery. `actions.tsx` contains transaction dialogs, `workbench.tsx` contains the Gaming workspace and inspector, and `sections.tsx` contains the administration views.

Start in Gaming with Cyberpunk selected. Open another workspace from the chevron next to the workspace title. Development provides a dirty working copy and a simulated qualified local eviction fixture. The sample Studio Archive project provides a three-way conflict. For a transfer failure, choose an outcome in the dry-run dialog and use **Recover / retry** in Operations. **Settings → Reset sample data** resets the demo.

The models are based on `docs/VAULT_ARCHITECTURE.md`, `docs/VAULT_ENCODING_ADDENDUM.md`, `docs/repository-assessment.md`, the project conversations and the selected Design 1 image. The workbench simulates operations, backend capabilities and access roles. It never requests local folder access, launches actual programs, connects to a storage service, or calls Tauri commands.
