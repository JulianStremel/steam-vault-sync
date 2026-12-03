# Universal Vault — Architekturspezifikation und Implementierungsauftrag

**Status:** Architekturentwurf aus der gemeinsamen Konzeptdiskussion · 03.12.2026  
**Adressat:** Codex / Implementierungsagent  
**Basisrepository:** https://github.com/lrsanchez/steam-vault-sync

Für Encoding, Deduplizierung, Codec-Bundles und Routing gilt das [Encoding-Addendum mit ADR 021–046](VAULT_ENCODING_ADDENDUM.md). Abschnitt 17 beschreibt den historischen v1-Prototyp, Abschnitt 18 den neuen Strict Mode.

## 0. Auftrag an Codex

Entwickle Steam Vault Sync schrittweise zu einem plattformübergreifenden, anwendungsunabhängigen Storage-Tiering-, Synchronisierungs- und Snapshot-System weiter. Steam ist die erste Referenzintegration, nicht die zentrale Domänenabstraktion. Nutze bestehende funktionierende Komponenten, sofern sie zur Zielarchitektur passen. Vermeide einen vollständigen Rewrite ohne begründete Notwendigkeit.

Diese Spezifikation dokumentiert Anforderungen und Architekturentscheidungen aus der Konzeptdiskussion; sie ist keine Bestandsaufnahme des aktuellen Repository-Codes. Prüfe deshalb zuerst den tatsächlichen Checkout, dessen Lizenz, Buildsystem, Tests, Datenbank, Kopieroperationen, Steam-Integration, lokale Laufwerkserkennung und Update-Workflow. Die bisherige Diskussion ging von Rust/Tauri 2/React/TypeScript/SQLite, normalen Verzeichniskopien und einem gestaffelten Update-Workflow aus. Diese Angaben sind im Checkout zu verifizieren. Insbesondere keine angeblich vorhandene Rücksynchronisierung, UNC-Unterstützung oder Linux-Kompatibilität voraussetzen.

**Arbeitsweise:**
1. Dokumentiere Ist-Architektur und Abweichungen zur Spezifikation in `docs/repository-assessment.md`.
2. Prüfe die Lizenz (in der Diskussion: PolyForm Noncommercial 1.0.0). Keine Relizenzierung oder kommerzielle Nutzung ohne entsprechende Rechte. Falls Wiederverwendung unzweckmäßig ist, dokumentiere eine alternative eigenständige Implementierung; nicht eigenmächtig das Repository wechseln.
3. Lege eine schrittweise Migration mit kleinen überprüfbaren Änderungen an. Erhalte bestehende Funktionen und Daten. Nutze zunächst Test-Vaults und künstliche Dateien, keine produktiven Steam-Installationen.
4. Beginne mit P0 (siehe Abschnitt 13). Lege Schnittstellen für spätere Funktionen an, implementiere aber nicht alle Optionen gleichzeitig.
5. Führe Tests aus und dokumentiere tatsächlich verifizierte Ergebnisse, offene Risiken und Plattformgrenzen. Keine angebliche Implementierung allein durch UI-Mockups.

## 1. Ziel und Anwendungsfälle

Primärer Anwendungsfall: große Steam-Spielebibliothek auf kostengünstigem NAS/HDD-Speicher, kleine schnelle lokale SSD. Ein Spiel soll bei Bedarf vollständig auf die lokale SSD geladen, regulär lokal gestartet, nach Änderungen inkrementell zurückgesichert und bei Platzbedarf wieder entladen werden. Während des Spiels sollen keine Remote-I/O- oder Dekompressionslatenzen durch das Vault entstehen.

Weitere Anwendungsfälle: Epic/GOG/andere Launcher, Playnite, Softwareprojekte, CAD, Unity/Unreal, Medienprojekte, KI-Modelle und Datensätze, normale Backups. Keine Launcher-spezifische Logik im Storage Core.

Zielplattformen: Windows und Linux (einschließlich Steam/Proton; Flatpak und Steam Deck als spätere Integrationsziele). NAS-agnostisch: lokaler Datenträger, USB, einfache SMB-Freigabe (z. B. WD My Cloud), Linux/TrueNAS/OpenMediaVault, optional NFS/S3 und Server-API. Keine Pflichtinstallation auf dem NAS.

Konkreter Hardwarekontext: Gaming-PC und Keller-NAS können über vorhandene Singlemode-Duplexfaser direkt verbunden werden (25–100 GbE als mögliche spätere Optionen), Cat6A für regulären Netzwerkverkehr. Alternativ dediziertes Storage-VLAN ohne Gateway. Die UDM soll nicht für Storage-Verkehr routen müssen. Keine Annahme bestimmter tatsächlich erreichter Durchsätze. Die Software muss auch über 1 GbE funktionieren.

## 2. Architekturübersicht

```mermaid
flowchart TD
  UI[Tauri GUI / CLI / Kontextmenü / Plugins] --> D[Lokaler Vault-Dienst]
  D --> W[Workspace- und Projektmanager]
  W --> P[Policy / Scheduler / Locks]
  W --> S[Sync / Hydrate / Evict / Snapshot]
  S --> C[CAS / Chunking / Codec / Packfiles / Index]
  S --> L[Native lokale Arbeitskopie: NTFS / ext4 / Btrfs]
  C --> B[Storage Backend Interface]
  B --> F[Filesystem: lokal / USB / SMB / NFS]
  B -. optional .-> A[Vault Server / S3]
  V[Read-only VFS: WinFsp / FUSE] --> C
```

Gemeinsamer Rust-Core; GUI, CLI, Hintergrunddienst und OS-spezifische Adapter getrennt. Storage-Core kennt keine Steam-App-ID-Semantik. Lokale Arbeitskopien sind normale Dateien. Das virtuelle Archiv ist eine zusätzliche Sicht, keine notwendige Schicht für das Spielen.

## 3. Domänenmodell und Datenhoheit

| Einheit | Verantwortung |
|---|---|
| Vault | Physischer Repository-Speicher, gemeinsame Packfiles, Index, profilgebundene Deduplizierung, Formatversion |
| Workspace | Lokaler Verwaltungsbereich, Konfiguration, Projektzuordnung, pro Client gebundener Root-Pfad |
| Projekt | Kleinste unabhängig ladbare, entladbare, synchronisierbare und versionierbare Einheit |
| Revision | Unveränderlicher, vollständig rekonstruierbarer Projektstand |
| Snapshot | Referenz auf eine Revision mit Zeitstempel, optionalem Namen, Schutz und Aufbewahrung |
| Datei / Manifest | Relative Pfade, Dateimetadaten, Reihenfolge und Referenzen auf Chunks |
| Chunk | Inhaltsadressierte deduplizierbare Speichereinheit |
| Packfile | Unveränderlicher Container vieler komprimierter oder roher Chunks |

Ein Workspace kann mehrere Projekte enthalten; ein Workspace mit einem einzigen Projekt ist derselbe Mechanismus. Ein Projekt kann mehrere Dateien und Verzeichnisse umfassen, nicht nur einen Ordner. Pfade relativ zum Workspace speichern; lokale Root-Zuordnung pro Client. Stabile IDs unabhängig von Namen und lokalen Pfaden.

Beispiel Steam-Workspace `C:\SteamLibrary` (Linux z. B. `/home/user/SteamLibrary`):

```text
steamapps/
  common/
    ELDEN RING/                  # Projekt Elden Ring
    Cyberpunk 2077/              # Projekt Cyberpunk
  appmanifest_1245620.acf         # Projekt Elden Ring
  appmanifest_1091500.acf         # Projekt Cyberpunk
```

Jeder Pfad darf standardmäßig nur einem Projekt gehören; auch überlappende Eltern-/Kindpfade und überlappende Workspace-Roots müssen geprüft werden. Unzugeordnete Dateien bleiben unangetastet. Keine automatische Löschung fremder Daten. Externe Pfade (etwa Spielstände außerhalb des Roots) nur über explizite spätere Zuordnungen oder separate Projekte; keine unkontrollierte Traversierung.

Projekterkennung: manuell (UI/Kontextmenü), gesamter Root als ein Projekt, je direktem Unterordner, Musterregeln, Plugin-basierte Erkennung. Für MVP manuelle Definition und Steam-Manifeste priorisieren.

## 4. Storage-Format, Kompression und Deduplizierung

### Anforderungen
- Content Addressable Storage (CAS), Hash über **unkomprimierte** Chunk-Inhalte, vorzugsweise BLAKE3. Der logische Hash ist profilunabhängig. Physisch werden identische Daten innerhalb derselben unveränderlichen Encoding-Domain projekt- und revisionsübergreifend einmal gespeichert. Jedes Pack gehört genau einer Domain.
- Jeder Chunk unabhängig dekodierbar; variable komprimierte Länge. RAW-Fallback für schlecht komprimierbare Daten.
- Manifeste referenzieren Chunk-IDs, nicht ausschließlich veränderliche physische Offsets. Index löst ID auf Pack-ID, Offset, gespeicherte Länge, Originallänge, Codec und Formatversion auf.
- Packfiles nach Veröffentlichung unveränderlich. Temporäre Packs vor Commit fertigstellen, validieren und dauerhaft speichern. Pack-/Index-Format versionieren; dokumentierte Byteordnung, Größenlimits, Prüfsummen, Wiederherstellung und Abwärtskompatibilität.
- Remote-Repository ist selbstbeschreibend und ohne lokale SQLite-Datenbank wiederherstellbar. Lokale SQLite dient als Cache, Katalog, Dirty Queue und Operationsjournal. Keine gemeinsam beschreibbare SQLite-Datei über SMB.
- Datenstrukturen und Formate vor Festschreibung prüfen; kein JSON pro Chunk zwingend erforderlich. JSON für lesbare Projektkonfiguration, kompakte binäre Index-/Manifestdarstellung bei Bedarf.

### Vorgeschlagene Struktur (kein bereits existierendes Format)

```text
Vault/
  vault.json
  packs/<pack-id>.bin
  indexes/<generation>.*
  manifests/<project-id>/<revision-id>.*
  refs/<project-id>/...
  workspaces/...
  locks/...
  staging/...
```

### Startparameter für Benchmarks, nicht fest verdrahtet

| Parameter | Entwurfswert |
|---|---|
| Chunkgröße | 8–16 MiB für große Dateien / vollständige Hydration |
| Chunking | Zunächst feste Chunks; FastCDC als Vergleich und spätere Strategie für verschobene Inhalte |
| Packfile-Größe | 256 MiB–1 GiB |
| Codecs | ZSTD, LZ4, RAW |
| ZSTD-Level | 3, 9, 16 vergleichen; 9 als Kandidat, kein festes Optimum |
| Dekompression | Parallele Worker, initial 4–12 als Testbereich |
| Transferpuffer | Begrenzt, 128–512 MiB als Testbereich |
| Mindestgewinn | 5 % als initiale heuristische Schwelle, konfigurierbar; unter 1 % typischerweise RAW |
| Hash | BLAKE3 |

Kleine Dateien separat sinnvoll bündeln, ohne ihre Dateigrenzen und Metadaten zu verlieren. Große Chunks reduzieren Metadaten- und Request-Overhead, erhöhen aber Read Amplification bei Random Reads und Re-Upload nach kleinen Änderungen. Daher Chunking-Strategie nach Workload evaluieren. Keine universelle optimale Blockgröße voraussetzen. Optional FastCDC, wenn Einfügungen feste Chunkgrenzen verschieben.

Komprimierte Chunks werden **auf dem Client** erstellt und als gewöhnliche Bytes über SMB übertragen. Auf dem NAS ist keinerlei Codec-Unterstützung erforderlich. Beim Hydratisieren komprimierte Daten direkt in den Client streamen, dort dekomprimieren, verifizieren und als normale Dateien auf die SSD schreiben. Keine zusätzliche vollständige komprimierte lokale Kopie erforderlich. Pipeline mit begrenzten Queues, Backpressure, parallelen Reads/Decode und kontrollierten Writes.

Metadaten-Overhead ist bei MiB-Chunks klein: beispielhafter eigener Indexeintrag 64 Byte, inklusive ZSTD-Frame-/Blockheader bei 16 MiB näherungsweise 470 Byte bzw. 0,0028 % (Modell, keine Garantie). Dateisystem-Alignment und viele Einzeldateien können wesentlich teurer sein. Packfiles reduzieren Dateioperationen. Kompressionsentscheidung anhand gemessener Nettogröße und Restore-Zeit, nicht allein theoretischer Metadatenschwelle.

Historische Gesprächsannahme: gemischte Spielbibliotheken könnten etwa 10–30 % einsparen; Einzelspiele stark unterschiedlich. Keine garantierte Rate. Kontrollierte eigene Benchmarks mit vollständigen aktuellen Spielen fehlen. Moderne Asset-Container können bereits stark komprimiert sein.

## 5. Storage-Backends und NAS-Varianten

### P0: passives Dateisystem-Backend
Native Dateizugriffe auf lokale Pfade, UNC (`\\NAS\Vault`) oder OS-gemountete SMB-/NFS-Freigaben. Kein eigener SMB-Stack. Range Reads über normale Dateioperationen; Packfiles und Index sind normale Dateien. WD My Cloud benötigt lediglich eine geeignete les-/schreibbare Freigabe und ausreichend Platz. Modellabhängige SMB-Funktionen, Locks, Flush und Rename prüfen.

### Optional: Vault Server
Rust-Dienst (z. B. Axum/Docker) mit demselben Repository-Format für konfigurierbare NAS-Systeme. Kann Index-/Commit-Koordination, Multi-Client-Leases, Scrubbing, Repacking/GC, Batch-/Range-Transfers und NAS-seitiges NVMe-Prefetch/Tiering übernehmen. Client bleibt für die Dekompression zuständig. API zunächst optional; HTTP als einfacher Ausgangspunkt, QUIC nur bei belegtem Nutzen. Später S3-Backend mit dessen eigener Commit-Semantik.

### Blockspeicher
Ein iSCSI- oder NVMe-oF-LUN mit NTFS/ext4 kann bereits als Dateisystem-Backend genutzt werden. Blockprotokolle komprimieren nicht automatisch die Nutzdaten. RAW-LUN-Backend würde eigene Allokation, Transaktionen, Index und Crash Recovery benötigen; nicht P0. Keine gleichzeitige Nutzung eines gewöhnlichen NTFS/ext4-LUNs durch mehrere schreibende Hosts. Erst SMB vs. iSCSI+Dateisystem mit identischen Packfiles benchmarken.

## 6. Lokaler Cache und Dateisystemintegration

**P0: vollständige lokale Hydration in normalen Ordnern.** Keine feste Partition und kein virtuelles Steam-Laufwerk nötig. Zielpfad dauerhaft pro Projekt/Client stabil. Cache-Budget global und optional pro Workspace, Mindestfreiplatz für OS, optional Pinning. Vor Hydration Speicherbedarf inklusive temporärer Dateien und Anwendungs-Updates prüfen. LRU nur für freie, synchronisierte, nicht gepinnte Projekte. Kein automatischer Löschvorgang bei ungeklärtem Zustand.

Operationen:
- `register`: Projekt und Pfade erfassen, keine Dateien ungefragt verschieben.
- `hydrate`: fehlende/benötigte Dateien rekonstruieren, vorhandene prüfen.
- `sync`: aktuellen Arbeitsstand als Revision veröffentlichen, lokale Daten behalten.
- `evict`: erforderlichen Sync durchführen, validieren, dann ausschließlich berechtigte Dateien entfernen.
- `exec`: Hydration, Anwendung starten, Nutzung markieren, nach Ende optional synchronisieren; nicht unmittelbar entladen, sofern kein Platzbedarf.
- `pin`: Projekt dauerhaft lokal halten.

**P1/P2: separates schreibgeschütztes virtuelles Archiv** via WinFsp (Windows) / FUSE (Linux), ggf. gemeinsame Bibliothek evaluieren. Explorer/Dateimanager zeigen alle Projekte und Snapshots, Dateizugriffe lösen Manifest → Chunk → Packfile-Range → Decode aus. Verzeichnislisting ohne Download sämtlicher Daten. Virtueller Mount optional mit Laufwerksbuchstabe oder Ordner.

**Experimentell später:** Windows Cloud Files API (Placeholder, Hydration/Dehydration), Linux FUSE mit Cache oder OverlayFS (Copy-up/Whiteouts beachten; OverlayFS cached reine Lesezugriffe nicht automatisch). Kompatibilität mit Steam, Anti-Cheat, DirectStorage, mmap und Änderungen testen. Kein transparentes On-Demand-Gaming als P0-Voraussetzung.

## 7. Steam und weitere Integrationen

Steam-Plugin erkennt Bibliotheken und `appmanifest_*.acf`, App-ID, Installationspfad, Build-/Depot-Metadaten. Zugehörige Manifeste als Projektbestandteile oder explizit vom Plugin verwaltete Metadaten behandeln. Steam darf während Restore/Entladen keine konkurrierenden Dateiänderungen vornehmen. Registrierung und Manifeständerungen nur im sicher koordinierten Zustand; konkrete Steam-Mechanismen im Checkout und auf Testinstallationen prüfen. Keine Dateien während Steam-Updates löschen. Steam-Client kann laufende Spiele/Downloads/Manifeste verändern; ein bloßer Prozessname oder ein Start-URI ist keine zuverlässige Sperre.

MVP: Start aus Vault-UI oder CLI: Platz prüfen → ggf. andere Projekte sicher entladen → Spiel vollständig hydratisieren → Steam-Zustand registrieren/abgleichen → regulären Steam-Start auslösen. Archivierte Spiele müssen in Steam nicht als installiert angezeigt werden; in der Vault-UI sind sie sichtbar. Automatisches Abfangen jedes nativen Steam-Starts ist noch nicht gelöst und kein MVP-Versprechen.

Windows-/Linux-Depots getrennt versionieren; gemeinsame Asset-Chunks innerhalb desselben Profils deduplizieren. Windows-Spiele unter Proton können häufig gleiche Daten nutzen, aber Manifest/Build/Kompatibilität prüfen. Proton-Prefix, Shadercache, Workshop, Mods, Spielstände und Cloud-Save-Status separat klassifizieren. Spielstände liegen oft außerhalb der Installation, daher niemals vollständige Save-Sicherung allein aus Game-Archiv ableiten. Kein DRM-/Anti-Cheat-Bypass.

Generischer Plugin-Vertrag: discovery, project mapping, pre-hydrate/pre-sync/pre-evict checks, launch, usage lifecycle, excludes, platform metadata. Später Epic/GOG/Playnite, VS Code etc. Generische Projekte ohne Plugin vollständig nutzbar. Git nicht ersetzen; Vault sichert/bereitstellt Arbeitsumgebung.

## 8. Synchronisierung, Konflikte und vorhandene Dateien

### Trigger und Richtlinien

Eine gemeinsame Sync Engine, unterschiedliche kombinierbare Trigger: manuell, vor Entladen (verpflichtend, falls Änderungen), nach Programmende, dateiereignisbasiert mit Debounce, zeitbasiert, Start-Reconciliation. Richtlinien global → Vault → Workspace → Projekt vererben und überschreibbar machen. Keine permanente Übertragung großer temporärer Steam-Updates.

| Profil | Trigger-Vorschlag | Retention / Cache |
|---|---|---|
| Games | Nach Programm-/Update-Ende, vor Eviction, beim Dienststart prüfen | 2 letzte Revisionen als Startwert, LRU und Pinning |
| Development | Nach 60 s Ruhe, zusätzlich alle 30 min, nach Ende, vor Eviction | 10 letzte Revisionen als Startwert, optional LRU |
| Archive | Manuell, vor Eviction | Benutzerdefiniert |
| Backup Only | Ereignis/Intervall/manuell | Nie automatisch entladen oder Remote-Änderungen lokal anwenden |

Windows ReadDirectoryChangesW / Linux inotify, z. B. via `notify`. Persistente Dirty Queue; zusammengefasste Änderungen, regelmäßiger Reconciliation-Scan, Overflow-/Offline-Erkennung. Datei-Metadaten dürfen als Optimierung dienen, nicht als alleiniger Nachweis vor destruktiven Operationen. Hashes für Inhaltsidentität; Änderungen während Lesen erkennen und erneut versuchen oder konsistenten Snapshot verwenden. Keine gemischte Revision als sicher ausgeben, wenn die Anwendung gerade zusammengehörige Dateien ändert. Anwendungshooks und native VSS/Btrfs/ZFS/LVM-Snapshots später; diese garantieren allein keine Anwendungskonsistenz.

### Drei-Wege-Vergleich (Base / Local / Remote)

Pro Client und Projekt letzten bestätigten gemeinsamen Stand (Base) persistieren. Remote-HEAD und tatsächlichen lokalen Zustand vergleichen. Unterscheide logisch gelöschte Dateien von absichtlich entladenen oder nie geladenen Dateien; letztere sind keine Tombstones. Ohne verlässliche Base sind divergierende gleichnamige Dateien Konflikte.

| Situation | Standardaktion |
|---|---|
| Ziel fehlt wegen Eviction oder nicht geladen | Aus gewünschter Revision rekonstruieren |
| Gleicher Pfad, gleicher Inhalt | Nutzdaten wiederverwenden; Metadaten gesondert vergleichen |
| Nur Remote geändert, Local entspricht Base | Remote übernehmen, falls Modus dies erlaubt |
| Nur Local geändert, Remote entspricht Base | Local erhalten und beim Sync veröffentlichen |
| Beide identisch geändert | Konfliktfrei übernehmen |
| Beide unterschiedlich geändert | Konflikt, keine automatische Überschreibung |
| Neue lokale Datei ohne Remote-Entsprechung | Erhalten; bei verwaltetem Pfad nach Regeln aufnehmen, sonst untracked |
| Neue lokale und Remote-Datei gleicher Namen | Hash prüfen, bei Abweichung Konflikt |
| Lokale Änderung vs. echte Remote-Löschung (oder umgekehrt) | Konflikt |
| Bewusste Löschung auf einer Seite, andere unverändert | Löschung nur nach Modus/Policy übernehmen und historisch sichern |
| Datei vs. Verzeichnis, Symlink, Groß-/Kleinschreibungskollision | Konflikt, nicht blind normalisieren |

Hydration kann identische lokale Dateien oder bereits vorhandene Chunks wiederverwenden. Vorhandene divergierende Daten niemals ungeprüft überschreiben. Benutzeroptionen: lokal behalten, Vault-Version wählen (lokale Version vorher sichern), beide Versionen behalten, abbrechen. Binärdateien nicht automatisch inhaltlich mergen; optional später Text-Three-Way-Merge. Steam-Spielrevisionen nicht blind aus zwei inkompatiblen Builds zusammensetzen. Restore zunächst planbar/Dry-run; Konflikte lösen, dann ausführen. Untracked/ignored Dateien auch bei Entladen nicht ungefragt entfernen.

## 9. Dateiregeln / Ignore-System

Gitignore-artige Pattern-Syntax (`.vaultignore` oder UI); globale, Vault-, Workspace- und Projektregeln. Präzedenz und Negation eindeutig spezifizieren (insbesondere Ausnahmen unter ausgeschlossenen Verzeichnissen); deterministische Auswertung auf relativen Pfaden. Bestehende `.gitignore` optional importieren, nicht automatisch gleichsetzen. Regeln gemeinsam für Scan, Sync, Restore, Konflikte, Eviction und Speicherberechnung nutzen. Historische Manifeste werden durch spätere Regeländerungen nicht verändert.

| Policy | Archivieren | Beim Entladen löschen | Verhalten |
|---|---|---|---|
| Managed (Standard) | Ja | Nur nach verifiziertem Commit | Reguläre Arbeitsdateien |
| Local Only / Ignore | Nein | Nein | Standard für ausgeschlossene Daten |
| Disposable | Nein | Explizit erlaubt, wenn sicher und nicht in Nutzung | Reproduzierbare Artefakte / temporäre Dateien |
| Backup Only | Ja | Nein | Nur sichern; kein automatisches Remote-Overwrite |
| Protected | Ja | Nein | Kein automatisches Überschreiben |

Beispiele: `Thumbs.db`, `.DS_Store`, `*.tmp`, `*.swp`, `*.pid`, `.~lock.*#`, `*.lck` als Kandidaten; keine pauschale Löschung sämtlicher Locks. `Cargo.lock`, `poetry.lock`, `uv.lock`, `package-lock.json` sind wichtige Abhängigkeitsdefinitionen. `node_modules/`, `target/`, `.venv/`, Shadercache etc. nur als explizit bestätigte Disposable-Regeln. `.env`, lokale Lizenz-/Schlüsseldateien optional Local Only; Geheimnisse nicht versehentlich in geteilte Vaults laden. Plugins bieten Profile an, Nutzer bestätigt sie.

Wird ein Pfad ignoriert, aus künftigen Revisionen ausschließen, ältere behalten, lokal nicht automatisch löschen. Wird Regel aufgehoben, erneut erfassen. `.vaultignore` und erforderliche Projektdefinitionen selbst sichern oder separat persistent verwalten.

## 10. Konsistenz, Transaktionen und Zustände

Lokale Dateien sind eine beschreibbare Arbeitskopie, nicht jederzeit verwerfbarer Cache. Dirty-Status heißt potenziell einzige Kopie neuer Daten. Projektzustände orthogonal modellieren: Availability (Remote/Partial/Local), Sync (Clean/Dirty/Diverged/Unknown), Operation (Idle/Hydrating/Syncing/Evicting), Usage (Free/InUse/Locked), Retention (Evictable/Pinned), Error (None/Conflict/Interrupted/Corrupted).

**Commit-Protokoll (konzeptionell):**
1. Projektoperation sperren, Base/Remote-HEAD und Quelle erfassen; konsistente Quelldaten sicherstellen.
2. Änderungen erkennen, neue Chunks in temporäre Packs schreiben; bekannte Chunks wiederverwenden.
3. Packs/Index vollständig validieren und auf dem Backend dauerhaft veröffentlichen (Flush/Close und Backend-spezifische Garantien beachten).
4. Neues unveränderliches Manifest erstellen und validieren. Erst wenn alle Referenzen erreichbar sind, HEAD über einen sicheren serialisierten Commit aktualisieren; erwartete Base/HEAD prüfen.
5. Lokalen Zustand und Journal aktualisieren. Bei Abbruch bleibt die bisherige gültige Revision erhalten. Verwaiste Objekte später kontrolliert sammeln.
6. Eviction erst nach erfolgreicher Bestätigung, erneuter Prüfung auf Änderungen und Nutzungsfreiheit. Keine unbekannten Pfade löschen; bei Race/Fehler stoppen.

Restore: Pfade und freie Kapazität validieren; temporäre Dateien auf demselben lokalen Volume; Hashprüfung, Datei-Rename/Replace nach erfolgreicher Rekonstruktion; persistenter Fortschritt. Multi-Datei-Restore ist nicht automatisch atomar: währenddessen Projekt/Anwendung sperren, Journal für Resume/Rollback, vollständige Verfügbarkeit erst nach Abschluss. Vorhandene Daten, die ersetzt werden sollen, gesichert behalten. Keine pauschale rekursive Löschung des Projekt-Roots.

Backend-Capabilities explizit modellieren. Rename allein garantiert keine durable Transaktion; SMB/NAS-Power-Loss-Semantik testen. Bei unklarer Durability keine automatische Eviction. Exklusiver schreibender Client pro Vault als konservativer P0-Default, neben lokalen Projektlocks. Wenn sichere Exklusivität auf einem Backend nicht gewährleistet werden kann, Schreibzugriff auf einen fest konfigurierten Client begrenzen. Multi-Writer später mit zuverlässiger serverseitiger Koordination/CAS, Generationen und Fencing; kein unsicheres Lease-Timeout als alleinige Autorität. Offline-Arbeit erlaubt, jedoch kein Commit bei unerwartetem HEAD ohne Konfliktprüfung.

Pfade gegen Traversal, Symlink-/Junction-Escape, Case-Kollisionen und Windows-reservierte Namen absichern. Linux-Rechte, Symlinks, ausführbare Bits, Zeitstempel und relevante Windows-Metadaten dokumentieren; nicht unterstützte Semantik sichtbar melden. Keine unkontrollierte Symlink-Verfolgung. Wiederherstellung fremder/unvertrauenswürdiger Manifeste validieren.

## 11. Revisionen, Snapshots, Backup und Garbage Collection

Jede geänderte erfolgreiche Synchronisierung erzeugt eine unveränderliche Revision. Ein Snapshot ist eine dauerhafte Referenz darauf (ID, Zeitpunkt, Beschreibung, Schutzstatus). Vollständiges logisches Manifest pro Revision bzw. äquivalente direkt auflösbare Manifeststruktur; Restore benötigt keine Kette von inkrementellen Datenkopien. Gemeinsame Chunks bleiben dedupliziert. Kein neuer Nutzdaten-Upload für unveränderten Stand. Snapshot-Pin/Retention getrennt von lokalem Cache-Pin.

Funktionen: Snapshot manuell oder zeitbasiert markieren, historische Datei oder Projekt wiederherstellen, Diff, Rollback als neue HEAD-Revision, alten Stand als unabhängiges Projekt auschecken, Snapshot-Browser im Read-only-VFS. Retention stündlich/täglich/wöchentlich/monatlich/jährlich und manuell geschützt; Regeln vererbbar. Alte Revisionen dürfen nicht entfernt werden, wenn sie noch benötigt werden (HEAD, Base/aktive Arbeitskopien, Pin, laufende Restore-/Commit-Transaktionen).

Garbage Collection: zunächst Markierung aller erreichbaren Chunks aus gültigen Wurzeln, später Sweep/Repacking. Löschen eines Snapshot-Refs gibt nicht zwingend sofort Platz frei. Unveränderliche Packs mit hohem Anteil toter Chunks in neue Packs kompaktieren; neuen Index vollständig veröffentlichen, Leser/aktive Transaktionen berücksichtigen, alte Packs erst danach löschen. Genügend temporären Freiraum verlangen. P0 sichere Retention/Referenzen und Dry-run; automatische destruktive GC erst nach belastbaren Recovery-/Concurrency-Tests. Passives NAS: Client übernimmt; optionaler Server: lokal ohne unnötige Netzwerktransfers.

Ein Vault, das nach Eviction die einzige Kopie hält, ist **kein redundantes Backup**. Deduplizierung erhöht die Auswirkung eines beschädigten gemeinsamen Chunks. Regelmäßige Integritätsprüfung, Index-Rebuild und zweite unabhängige Kopie vorsehen. Später Append-only-Berechtigungen, getrennte GC-Identität, Verschlüsselung, Replikation, NAS-Snapshots. Logisch unveränderliche Packs sind über gewöhnliches beschreibbares SMB nicht automatisch ransomwarefest. Backup-Only-Modus darf niemals eigenmächtig lokal löschen oder Remote-Versionen anwenden.

## 12. UI, CLI, Module und Schnittstellen

UI: Vault hinzufügen/öffnen, Root als Workspace registrieren, Dateien/Ordner als Projekt gruppieren, Erkennungsvorschläge, Projekte mit Status/Größe/Cache/Dirty/Pin/Revision anzeigen, Laden/Sync/Entladen/Starten, Regel- und Policy-Editor, Konfliktdialog mit Dry-run, Snapshots, Fortschritt/Abbruch/Resume, Speicherbedarf und Fehler. Kontextmenü später OS-spezifisch (Windows Explorer, Linux-Dateimanager); keine Voraussetzung für MVP.

Beispiel-CLI (Entwurf, kein vorhandenes Interface):

```text
vault workspace add <path> --vault <id>
vault project add <workspace> <paths...>
vault hydrate <project>
vault sync <project>
vault evict <project> --dry-run
vault evict <project>
vault exec <project> -- <command>
vault snapshot create <project> --label <name>
vault restore <project> --revision <id>
vault verify <vault>
vault mount <vault> <mountpoint> --read-only
```

Sinnvolle modulare Grenzen (an bestehende Repo-Struktur anpassen): `vault-format`, `chunk-store` (hash/chunk/codec/packs/index), `storage-filesystem`, `workspace/project`, `policy`, `sync/change-detection/conflicts`, `revision/snapshot/retention`, `transaction/recovery`, `cache`, `daemon/cli`, `integration-steam`, `vfs-windows/linux`, optional `vault-server`. Rust-Bibliotheken als Kandidaten: zstd-rs, lz4_flex, blake3, fastcdc, rayon, tokio, serde, rusqlite, notify, später WinFsp/fuser/windows-rs/Axum. Versions-/Lizenz-/Plattformprüfung vor Einbindung. Restic/Kopia als technische Referenzen und mögliche wiederverwendbare Engine prüfen; keine unreflektierte neue Storage Engine, falls vorhandene Komponenten alle benötigten Semantiken liefern. Keine unentschiedene Backend-Abstraktion als Grund für Overengineering.

Backend sollte Pack-Range-Reads, unveränderliche Objekte schreiben, Objekte auflisten/prüfen, sicheren Ref-Commit und Capabilities abbilden. Nicht ausschließlich `get_chunk`/`put_chunk` anbieten, da Pack-Layout, Batch-I/O und Commit-Atomarität sonst unklar bleiben. Plugin-API vom Storage-Format trennen.

## 13. Priorisierte Implementierung und Abnahmekriterien

### P0 — sichere lokale Arbeitskopien und portables Vault

- M0: Repository-Audit, Build/Tests, Lizenz, Migrationsplan, dokumentierte Formatentscheidung und Golden Fixtures.
- M1: Generischer Projekt-/Workspace-Katalog, passives Filesystem-Backend (lokal/UNC), versionierte komprimierte Packfiles, Hash/Index/Manifest, Restore und Verify. Erst CLI/testbare Core-Funktionen; bestehende GUI später anbinden.
- M2: Transaktionale Revisionen, Snapshots, Recovery-Journal, sichere Hydration/Sync/Eviction, vorhandene Dateien/Three-Way-Konflikte, Ignore-Policies und Dry-run. Keine automatische destruktive GC.
- M3: Cache-Budget, Pinning, LRU, Scheduler und Dirty Queue; Steam-Referenzintegration mit kontrolliertem Start und Update-Abgleich; GUI; Windows/Linux-Testmatrix.

P0-Abnahme: Testprojekt mit mehreren Pfaden, großen und kleinen Dateien vollständig archivieren und bitidentisch restaurieren; zweite Revision nur neue eindeutige Chunks speichern; alten Snapshot korrekt laden; Änderungen nach Restore zurücksichern; Projekt sicher entladen und wieder laden; keine Daten bei Konflikten, fehlgeschlagenem Commit, Verbindungsabbruch, vollem Datenträger oder fremden Dateien verlieren. Gleiches Repo von Windows und Linux lesen; Schreibzugriff zunächst kontrolliert exklusiv. Bestehendes Vault-Format nicht stillschweigend umwandeln; Migration mit neuer Zielstruktur und verifizierter Wiederherstellung, Original behalten. Steam-Funktion in isolierter Testbibliothek prüfen.

### P1 — Komfort und vollständige Plattformintegration

Vollständige UI und Kontextmenü, robuste automatische Sync-Trigger, Read-only-VFS für Explorer/FUSE inkl. Snapshots, Retention und sicherer Garbage Collector, Benchmark-optimierte Chunk-/Pack-Strategien, mehr Launcher und generische `exec`-Integration.

### P2/P3 — optionale Erweiterungen

Windows Cloud Files / Linux On-Demand und Predictive Prefetch, beschreibbares VFS, NAS-Server und NAS-NVMe-Tiering, Multi-Writer, S3, Replikation/Verschlüsselung/Append-only, ggf. RAW-Blockbackend. Nur nach Messung und mit eigener Abnahme. Keine Notwendigkeit für P0.

## 14. Test- und Benchmarkplan

- Unit-/Property-Tests: deterministisches Chunking, RAW/LZ4/ZSTD Roundtrip, Index- und Manifest-Parsing, Grenzwerte, kollidierende/ungültige Pfade, Rule-Präzedenz, Three-Way-Zustandsmatrix, Tombstone vs. Eviction.
- Integration: lokale Dateisysteme, UNC/SMB, Windows/Linux; Cross-Platform-Dateinamen, Rechte und Symlinks; unbekannte lokale Dateien; vollständige und partielle Restore-Reuse; mehrere Workspaces, profilgebundene Deduplizierung, revisionsübergreifend.
- Fault Injection: Abbruch vor/nach jedem Commit-Schritt, beschädigte Packs/Index, fehlende Objekte, NAS-Verbindungsabbruch und Neustart, ENOSPC, Prozesskill, Dateiänderung während Sync/Restore/Eviction, Watcher-Overflow, gleichzeitiger Zugriff und Lockverlust. Nach Recovery entweder alter oder neuer vollständiger Stand; keine stille Datenlöschung.
- Performance: identischer Spielbestand RAW/LZ4/ZSTD 3/9/16, feste 1/4/8/16 MiB vs. FastCDC, Pack 256 MiB/1 GiB vs. Einzelchunks. Messen: Verhältnis inklusive Metadaten, dedup/Update-Transfer, HDD-Lesedurchsatz, Netzbytes, CPU/RAM, SSD-Dauer-Schreibrate, Zeit bis spielbereit, lokale Random-Read/QD1 und Startzeiten. Kalt-/Warmcache getrennt; repräsentative AAA-Spiele und kleine Entwicklungsdateien. SMB vs. iSCSI+Dateisystem mit gleichem Inhalt optional.
- Idealisierter Restore-Durchsatz in Originalbytes/s: min(HDD-Durchsatz × Ratio, Netzwerk-Nutzdurchsatz × Ratio, Decoder-Output, SSD-Schreibrate). Ratio = Originalgröße / gespeicherte Größe. Kein garantiertes Ergebnis; Reuse, Metadaten, Parallelität und I/O-Muster separat messen.

## 15. Architekturentscheidungen (ADR-Register)

| ADR | Entscheidung | Abgewogene Alternative / Grund |
|---|---|---|
| 001 | Lokale vollständige Arbeitskopie als primärer Modus | Direktes SMB/iSCSI/NVMe-oF-Gaming hat Remote-Latenz und ggf. Launcher-/DirectStorage-Probleme; lokaler NTFS/ext4-Zugriff vermeidet diese Vault-bedingten Latenzen. |
| 002 | Clientseitige Vorkompression | ZFS dekomprimiert vor normalem SMB-Read; SMB-Protokollkompression abhängig von Server und benötigt Re-Encoding. Vorkomprimierte Dateien sparen Speicher und Netzwerk, NAS bleibt passiv. |
| 003 | CAS mit logischen Original-Hashes und homogenen Packs pro Profil (ADR 021/023/035) | Ganze ZIP-/7z-Archive erschweren Updates/Random Reads; Einzelchunk-Dateien erhöhen Metadaten/Seek-Aufwand. Packs ermöglichen Range Reads, Deduplizierung und effiziente Revisionen, erfordern aber Index/GC. |
| 004 | Unveränderliche Encoding-Policy mit profildeterminiertem RAW-Fallback (ADR 022/024) | LZ4 schneller, ZSTD oft kleiner; höhere Kompressionsstufen nicht immer vorteilhaft. Reale Spielebenchmarks erforderlich. |
| 005 | Filesystem-Backend vor RAW-Blockbackend | iSCSI ist nur Blocktransport, kein automatischer Kompressionsmechanismus. Eigene RAW-Allokation unnötig komplex ohne belegten Vorteil. |
| 006 | NAS-agnostischer Core, Server optional | WD My Cloud soll ohne Installation funktionieren; TrueNAS/Linux-Dienst kann Koordination, Repacking und Prefetch optimieren. Identisches Format. |
| 007 | Windows und Linux, gemeinsamer Rust-Core | OS-spezifische Dateisystem-/Steam-Semantik in Adapter isolieren; nicht zwei Storage Engines. |
| 008 | Workspace als Container, Projekt als Lifecycle-Einheit | Ein Workspace pro Spiel vervielfacht Konfiguration; ein Workspace als einzige Sync-Einheit wäre zu grob. Ein-Projekt-Workspace bleibt möglich. |
| 009 | Mehrere Pfade pro Projekt | Steam-Appmanifest liegt außerhalb des eigentlichen Spielordners; generische Projekte benötigen ebenfalls zusammengehörige Pfade. |
| 010 | Kombinierbare Sync-Trigger | Nur Eviction wäre für aktive Projekte zu riskant; permanente Sync bei jedem Event belastet Updates. Debounce, Zeit und Abschluss kombinieren. |
| 011 | Three-Way-Konfliktprüfung, kein blindes Overwrite | Timestamp-/Last-writer-wins kann Änderungen zerstören. Eviction ist keine Löschung im logischen Projekt. |
| 012 | Ignore ≠ Disposable | Nicht gesicherte Dateien dürfen nicht implizit gelöscht werden; Lockfiles können wichtige Dependency-Manifeste sein. |
| 013 | Unveränderliche Revisionen/Snapshots von Anfang an | CAS erlaubt günstige historische Stände, ohne Backup-Ketten. Retention und sichere GC sind erforderlich. |
| 014 | Transaktionaler Commit vor destruktiven Operationen | Unvollständige Übertragung oder konkurrierende Änderungen dürfen gültige Datenstände nicht ersetzen. |
| 015 | VFS getrennt vom lokalen Performance-Modus | WinFsp/FUSE für Browsing sinnvoll; keine zusätzliche Treiberschicht im Gaming-I/O-Pfad. CFAPI/On-Demand erst nach Kompatibilitätstests. |
| 016 | Lokal behalten bis Platz benötigt wird | Sofortiges Entladen nach jedem Start erhöht Transferzeit und SSD-Schreibzyklen; LRU/Pinning sind sinnvoller. |
| 017 | Universelle Engine, Steam als Runtime-Plugin, versionierte Codec-Bundles für Speicherformate (ADR 045) | Andere Launcher, Softwareprojekte, CAD/KI/Backup nutzen dieselbe Lifecycle- und Storage-Logik. |
| 018 | Bestehendes Basisrepo zunächst evaluieren | Wiederverwendung spart UI/Steam-Arbeit; umfangreicher Umbau und Lizenz könnten eigenständige Entwicklung rechtfertigen. Nutzer möchte Start mit Steam Vault Sync; kein ungefragter Rewrite. |
| 019 | Lokal SQLite, portables Repository | Geteilte SQLite über SMB bringt Lock-/Konsistenzrisiken. Remote-Format muss ohne lokale DB rekonstruierbar bleiben. |
| 020 | Single Writer als P0-Sicherheitsgrenze | Multi-Client-Konflikte und SMB-Lock-Semantik zu riskant für frühe destruktive Operationen. Serverkoordination später. |

## 16. Offene Entscheidungen und Annahmen

Nicht als validierte Tatsachen behandeln: tatsächliche Ist-Implementierung und Lizenz des Basisrepos; genaue Pack-/Index-Kodierung und Commit-Semantik über verschiedene SMB-NAS; Chunkgrößen und Codec-Level; tatsächlicher Kompressionsgewinn; Steam-Manifest-Handling und automatischer Start aus Steam selbst; Linux-/Proton-/Flatpak-Kompatibilität; CFAPI-/WinFsp-/FUSE-/Anti-Cheat-Verhalten; sichere GC; Verschlüsselungs-/Schlüsselmodell und Multi-Writer. Restic/Kopia-Reuse ist eine Evaluierungsoption, kein Beschluss.

Zusätzliche konservative Präzisierungen in dieser Spezifikation gegenüber der Diskussion: P0 auf einen schreibenden Client begrenzen, destruktive GC verschieben, Restore-Journal und Path-Safety explizit fordern, Formatmigration nicht in-place durchführen. Diese sind Sicherheitsvorschläge für den Start und sollen bei der Repo-Evaluation überprüft werden. Die Nutzerentscheidung, mit dem Basisrepository zu beginnen, hat Vorrang vor früherer Tendenz zum Rewrite.

**Definition of Done für jeden Meilenstein:** kompilierbarer Code, reproduzierbare Tests, dokumentierte tatsächliche Ergebnisse und Abweichungen, keine stillen destruktiven Defaults, verständlicher nächster Implementierungsschritt. Beginne mit M0 und einem kleinen, isolierten M1-End-to-End-Prototyp; nicht mit komplexem VFS oder einem NAS-Server.

## 17. Implementierungsstand M1a

Dieser Abschnitt protokolliert die Entscheidungen für den isolierten Rust-Prototyp in `crates/vault-core`. Der [Repository-Audit](repository-assessment.md) enthält den verifizierten Ausgangsstand sowie die Schritte bis zur P0-Abnahme.

**Umfang.** Der CLI-Aufruf erhält eine lokale Workspace-Root, eine vom Aufrufer gewählte Projekt-ID und explizite relative Pfade. Er archiviert reguläre Dateien und Verzeichnisse einschließlich leerer Verzeichnisse. Eine Revision ist ein unveränderliches Vollmanifest. Sie kann über ihre ID unabhängig von der Quelle verifiziert und in einen neu erzeugten Ordner restauriert werden. Wiederholte Archivierung desselben Inhalts und derselben Pfade unter derselben Projekt-ID erzeugt dieselbe Revision; bereits gespeicherte Chunks werden vaultweit wiederverwendet.

**Provisorisches Format Version 1.** Ein neuer Root enthält `vault.json` (exakter Formatmarker), `writer.lock`, `packs/`, `manifests/` und `staging/`. Die folgenden Bytes dienen dem Prototyp und den Golden Fixtures. Ein öffentliches Kompatibilitätsversprechen folgt erst nach Backend- und Engine-Abnahme.

- Packdateien beginnen mit acht ASCII-Bytes `UVPACK01`. Jeder Datensatz enthält 32 Byte BLAKE3 des Rohinhalts, zwei Little-Endian-`u32`-Längen (roh, gespeichert), ein Codec-Byte und die gespeicherten Nutzdaten. Codec 0 ist RAW, Codec 1 ZSTD. Roh-Chunks sind maximal 8 MiB groß, außer dem letzten Chunk einer Datei haben sie genau 8 MiB. ZSTD-Level 3 wird bei mindestens 5 % Ersparnis verwendet. Ein Pack pro Archivierung, maximal 256 MiB inklusive Header. Ein Aufruf mit mehr neuen gespeicherten Daten bricht ab. Pack-Rotation folgt in M1b.
- Der Index wird aus den Pack-Headern aufgebaut und bildet Chunk-ID auf Datei, Offset, Längen und Codec ab. Manifeste enthalten keine physischen Offsets. Die lineare Header-Suche ist eine vorläufige Abweichung vom geplanten persistenten Generationsindex. Sie hält den Wiederaufbau ohne SQLite unmittelbar testbar.
- `manifests/<revision>.json` enthält `version`, `project` und die nach Pfad sortierten `entries`. Ein Eintrag trägt `kind: directory` oder `kind: file` mit Bytezahl und geordneter Liste der kleingeschriebenen Hex-Chunk-IDs. Die Revisions-ID ist BLAKE3 über die exakten kompakten JSON-Bytes. Manifestlimit 32 MiB. Der Leser prüft Namenshash, kanonische Serialisierung, Pfade, Chunkanzahl, Chunk-Hash und rekonstruierte Dateilänge.
- Der Writer sperrt die Vault-Lockdatei exklusiv. Neue Packs werden im Staging geschrieben, synchronisiert und durch erneutes Lesen geprüft. Bestehende referenzierte Chunks werden vor Wiederverwendung geprüft. Danach folgt die Veröffentlichung des Packs vor dem Manifest mit Dateioperationen ohne Überschreiben und Verzeichnis-Flush auf Unix. Bei einem Abbruch nach Pack-Veröffentlichung kann ein vollständiger unreferenzierter Pack verbleiben. Der nächste Aufruf kann seine Chunks wiederverwenden. Staging-Reste bleiben außerhalb des Index. Bei einem Fehler nach Veröffentlichung kann die vollständige Revision bereits vorliegen. Eine Wiederholung ergibt die gleiche ID.

**Sicherheitsgrenzen der ersten Scheibe.** Nur mit ruhenden Testquellen und vom Aufrufer kontrollierten lokalen Roots ausführen. Link- und Reparse-Einträge, Traversal, reservierte Namen, ASCII-Case-Kollisionen und überlappende Pfadauswahlen werden abgelehnt. Die konservative ASCII-Pfadmenge und Prüfung von Länge/Änderungszeit dienen als erste Sicherung. Vollständige Unicode-Portabilität, Race-Sicherheit gegen gleichzeitige Pfadänderungen, projektübergreifende Pfadzuordnung, plattformübergreifende Dateimetadaten und Anwendungskonsistenz brauchen eigene Abnahme. Dateirechte, Zeitstempel, ACLs und Symlink-Semantik werden derzeit nicht restauriert.

Restore schreibt ausschließlich in einen neu erzeugten Ordner und gibt dessen Pfad nach Verifikation zurück. Ein Prozessabbruch kann dort eine Teilkopie hinterlassen. Ein Restore-Journal und die Integration mit bestehenden Arbeitskopien folgen in M2. Die Pfade der Quelle und bestehende Ausgabedaten werden nicht verändert. UNC/SMB, Windows-Verzeichnisdurabilität und Stromausfallverhalten wurden nicht validiert. Der Prototyp hat keinen HEAD, keine Snapshot-Namen, keine Konfliktauflösung, keine Eviction und keine Lösch- oder GC-Operation. Der alte Steam-Datenträger bleibt ein eigenständiges Format ohne automatische Migration.

## 18. Strict-Profile-Prototyp v2

`init-strict` initialisiert ein neues Repository. `init` und der bestehende v1-Leser/-Writer behalten die bisherige CLI-Semantik. Der Repository-Marker bestimmt das Format. v1-Chunks gehören zu einem impliziten Legacy-Bereich. Ihre Header belegen RAW oder ZSTD und die Längen. Der untersuchte v1-Writer benutzt Level 3 und 5 % Mindestgewinn. Die Herkunft und Encoderparameter einzelner historischer Chunks lassen sich daraus nicht rekonstruieren.

Für v2 liegen zwei feste Profildefinitionen unter `profiles/<id>`. Ihre kanonischen Bytes sind ASCII, LF-terminiert, in fester Feldreihenfolge. Die ID ist die kleingeschriebene Hexdarstellung des 32-Byte-Ergebnisses von BLAKE3 derive_key mit Kontext `Universal Vault encoding profile v1` über diese Bytes. Encoder-Policy 1 benutzt die Standardparameter der gebündelten ZSTD-Implementierung mit explizitem Level 1 oder 9, Identity-Transformation, ohne Dictionary und mit 5 % Mindestgewinn. Inhaltsrelevante Änderungen erfordern eine neue Profildefinition. Chunking (8 MiB) ist davon unabhängig. Das versionierte integrierte Bundle `codecs/zstd-raw-v1` beschreibt RAW und RFC-8878-Frames einmal für beide Profile. Leser prüfen die erwarteten Definitionsbytes vor Restore.

`domains/<id>/*.bin` beginnt mit `UVPACK02` und den 32 binären Bytes der Profil-ID. Es folgen die v1-Datensätze mit 41-Byte-Header. Der Index wird nur für die referenzierte Domain aufgebaut und prüft den Pack-Header. Version-2-Manifeste speichern die feste Domain einmal im Feld `domain`. Der Schlüssel eines physischen Chunks besteht damit aus Domain und BLAKE3 des Originalinhalts. Auch ein RAW-Chunk verbleibt in seiner Domain. Die Veröffentlichung erfolgt weiter unter exklusiver Writer-Sperre mit Packs vor dem Manifest.

`workspaces/<id>` und `projects/<id>` sind einmalig veröffentlichte Registrierungen. Ein Workspace speichert sein Primärprofil und Fingerabdrücke des kanonischen Root-Pfads samt Vorfahren für die Überlappungsprüfung auf dem einzigen schreibenden Client. Ein Projekt speichert Workspace-ID, relative Pfade und einen optionalen Override. Archivierung prüft Root und Pfadmenge. Restore benutzt ausschließlich die Domain des historischen Manifests. Die lokale Bindung ist vorläufig pfadgebunden. Umzug, mehrere Client-Bindungen und sichere Erkennung aller Mount-Aliase sind offen.

Die Revisions-ID umfasst weiterhin die vollständigen Manifestbytes einschließlich der Domain. Vor einer Migration braucht die logische Historie deshalb eine eigene stabile Zuordnung zu physischen Manifestgenerationen. Eine spätere Streaming-Recompression muss alle erhaltenen Stände lesen, Originalhashes prüfen, Zielrepräsentationen verifizieren und die neue Zuordnung atomar veröffentlichen. Rechunking streamt die geordnete Bytefolge je Datei und darf deren historische Metadaten nicht verändern. Profilwechsel bleiben bis dahin gesperrt. Künftige Routing-Allowlisten gehören ausschließlich in Workspace- und Projektregeln. In v2 gibt es nur die primäre Domain.

## 19. P0.3 — lokaler Arbeitsstand und manuelle Synchronisierung

**Bindung und Zuständigkeit.** Ein Linux-Client bindet eine bereits registrierte v2-Projekt-ID an den registrierten kanonischen Workspace-Root und einen privaten, neu angelegten lokalen Zustandsordner. Die Operationen prüfen die Registrierung erneut. Der Zustandsordner liegt außerhalb von Vault und Workspace. Er enthält Bindung, lokale Sperre, Inventar, Base-Revisions-ID, explizit unmaterialisierte Pfade, Hydration-/Dirty-Status, Indexgeneration und Operationsjournal. Diese erste Implementierung verwendet versionierte, prüfsummengeschützte JSON-Dateien mit temporärem Schreiben, Datei-Flush, Rename und Verzeichnis-Flush. Ein Vault benötigt diese Dateien für die historische Wiederherstellung nicht.

**Domain-Index.** Unter der Writer-Sperre ermittelt der Client je Domain eine Generation aus der sortierten Liste von Pack-Pfaden, Device, Inode, Bytezahl und hochauflösender ctime. Ein neuer oder geänderter Pack wird über einen offenen Deskriptor sequentiell gelesen. Die Prüfung umfasst Domain, Recordgrenzen, decodierte Länge und Originalhash. Ein gültiger lokaler Packindex liefert danach die Chunkpositionen und Längen. Warme Dedup-Treffer brauchen ausschließlich lokale Hash-Lookups. Vor Manifestveröffentlichung werden tatsächlich benötigte Referenzen gegen die aktuelle geprüfte Generation aufgelöst. Die Generationsannahme gilt für einen kooperativen Writer auf lokalen Linux-Dateisystemen. Ungeprüfte Netzwerk-Dateisysteme sind für diesen Cachepfad gesperrt. Cacheeinträge sind pro Bindung lokal und wiederaufbaubar.

**Sync.** Der Client erfasst alle registrierten Teilbäume gemäß Policy. Für unveränderte Dateien können passende Inode-/ctime-Merkmale und das letzte bestätigte Dateimanifest im ersten Durchlauf die Chunkliste liefern. Vor Veröffentlichung erfolgt ein unabhängiger Inhaltsvergleich der Quelle. Neue Chunks werden nur in der gebundenen Domain kodiert. Eine eindeutige Paarung aus verschwundenem und neuem Dateipfad mit identischer Chunkfolge wird als Umbenennung gemeldet. Mehrdeutige Paare bleiben Löschungen und Neuanlagen. Fehlende zuvor materialisierte Dateien sind lokale Löschungen. Explizit unmaterialisierte Pfade behalten ihre alten Referenzen. Die unveränderliche Revision bekommt erst nach Veröffentlichung eine lokale Base-Bindung. Es gibt weiterhin keinen gemeinsam beschreibbaren Projekt-HEAD. Eine leere v2-Dateiliste kann die Löschung des letzten registrierten Inhalts darstellen. Frühere Prototyp-Binaries lehnen dieses Sonderformat beim Lesen ab.

**Hydration.** Vor dem ersten Schreibzugriff vergleicht der Client Base, lokalen Istzustand und Zielmanifest. Gleicher Inhalt bleibt liegen. Neue oder bekanntermaßen unmaterialisierte Dateien werden nach Prüfung der Chunks und Flush als neue Namen veröffentlicht. Lokale Änderungen bei unverändertem Ziel bleiben dirty. Abweichende beidseitige Änderungen sowie Änderungen, die einen vorhandenen Namen ersetzen oder entfernen müssten, stoppen den Vorgang mit einem Pfadbericht. Ein vorhandener Fremdpfad wird nicht entfernt. Für eine neue Bindung kann `bind-base` explizit einen teilweise materialisierten Ausgangsstand registrieren. Die Projektion historischer Revisionen bleibt über `restore` in einen frischen Ordner möglich.

**Dateiregeln.** Die optionale lokale Policy-Datei kann mehrere Vaults verwalten. Auswertung in der Reihenfolge global, Vault, Workspace, Projekt, bei Gleichrang zuletzt passende Regel. Eine Regel bezeichnet einen portablen relativen Pfad samt Nachkommen. Ein ausgeschlossener Vorfahr wird nicht traversiert. Managed wird archiviert und bei fehlendem Ziel hydratisiert. Local-only und disposable werden übersprungen und bleiben liegen. Backup-only und protected werden archiviert und bei der automatischen lokalen Materialisierung ausgespart. Protected und backup-only bleiben außerhalb des Eviction-Plans. Glob-Muster und interaktive Konfliktauflösung sind offen.

**Recovery und Grenzen.** Sync speichert zunächst die Absicht und vor Veröffentlichung das konkrete Manifest. Recovery scannt bei einer frühen Unterbrechung neu oder vollendet die Veröffentlichung derselben vorbereiteten Revision. Hydration protokolliert die Ziel-ID vor der ersten Änderung. Nach Abbruch berechnet der Client den Plan erneut und erkennt bereits installierte Dateien am Inhalt. Ein Policy-Fingerabdruck verhindert Replay mit veränderten Regeln. Eine nicht mehr vereinbare lokale Änderung wird gemeldet. Der Client braucht für gewöhnliche Operationen weder Systemdienst noch erhöhte Rechte. Workspace-Zugriffe nutzen Linux-Deskriptoren mit `openat2`, verbieten Symlinks und Mountwechsel und veröffentlichen verifizierte anonyme temporäre Dateien ohne Überschreiben per `linkat`. Kontrollierte Roots und ruhende Anwendungen bleiben nötig. Der Eviction-Befehl erstellt ausschließlich einen Dry-run. Windows-/SMB-Semantik, Anwendungslocks, Mehrclientbetrieb und Stromausfallsicherheit sind offen.

## 20. P0.4 – veröffentlichter Domain-Index und Backend-Abnahme

**Formatgrenze.** `init-indexed` erzeugt ausschließlich neue Vaults im Format 3. Der exakte Marker verlangt `domain-index-v1` und `empty-manifest`. Ein unbekannter Marker oder ein unbekanntes Pflichtmerkmal sperrt den Zugriff bereits beim Öffnen. Die bisherigen Formate behalten ihre Marker. Ein neues leeres Vollmanifest setzt Format 3 voraus. Bereits veröffentlichte leere v2-Manifeste bleiben unter ihrer unveränderten ID lesbar. Diese Grenze schützt ältere v2-Programme, die leere Manifeste ablehnen. Domain- und Revisions-IDs sowie die kanonischen v2-Manifestbytes bleiben im neuen Repository gültig.

**Index und Veröffentlichung.** `indexes/HEAD` enthält eine BLAKE3-Prüfsumme und ein versioniertes JSON-Dokument mit zufälliger Repository-ID, Repository-Generation und einem Eintrag je strikter Domain. Ein Pack erhöht beide zugehörigen Generationszähler. Reine Manifestveröffentlichungen verändern sie nicht. Je Domain referenziert HEAD einen unveränderlichen Checkpoint und bis zu 15 neue Packtabellen. Jede 16. Veröffentlichung fasst deren Inhaltsadressen in einem neuen Checkpoint zusammen. Eine Tabelle beschreibt genau einen Pack mit Profil-ID, physischer Pack-ID, Größe, Chunk-IDs, Offsets, Codec und Längen. Die physische ID ist BLAKE3 über den v2-Packkörper und steht als 32-Byte-Footer im v3-Pack. Der Pfad ergibt sich aus der Domain und dem Hexnamen. Diese IDs erlauben eine unabhängige Prüfung der logischen Chunks und ihrer physischen Repräsentation.

Die Writer-Sperre umfasst die Operation. Der Client prüft den beobachteten HEAD vor Veröffentlichung, synchronisiert zuerst den Pack und seine unveränderlichen Indexobjekte und ersetzt HEAD per Rename. Anschließend validiert er Manifestreferenzen und veröffentlicht das unveränderliche Manifest. Historische Objekte bleiben erhalten. Nach Abbruch können vollständige, unerreichbare Objekte zurückbleiben. Gleiche bereits vorhandene Packbytes werden beim Wiederanlauf geprüft. Ein automatisches Suchen verschobener Packs oder eine Reparatur durch Umschreiben historischer Manifeste ist nicht vorgesehen.

**Lesepfade.** Ein kalter Client liest die Indexmetadaten und pro referenziertem Pack den 40-Byte-Header sowie den 32-Byte-Footer. Er prüft Größe, Domain, Identität, Datensatzgrenzen und dekodierte Längen aus der Tabelle. Bei einer Aktualisierung verwendet er hashgeprüfte lokale Tabellen und lädt fehlende Tabellen nach. Vorhandensein und Größe entfernter Tabellen werden auch bei Cachetreffern geprüft. Eine lokale, gesperrte Quittung erkennt einen beobachteten Generationsrückschritt oder einen abweichenden HEAD derselben Generation. Chunk-Lookups erfolgen im Speicher. Die Laufzeit und der Metadatenverkehr wachsen weiterhin mit der Anzahl der Packs, der Speicherbedarf mit der Chunkanzahl einer Domain. Der lokale Cache ist entbehrlich und keine gemeinsame SMB-Datenbank. `scrub` liest den autoritativen Index und prüft sämtliche gespeicherten und dekodierten Packinhalte der gewählten Domain. `verify` und `restore` prüfen jede benötigte Chunkfolge einer Revision.

**Betriebsgrenzen.** Ein Linux-Client kann Format 3 über ein gemountetes SMB-Repository verwenden. Zustand und Arbeitsdateien liegen auf qualifizierbaren lokalen Dateisystemen. Der Prüfstand umfasste Samba, zwei Linux-CIFS-Verbindungen, eine nicht privilegierte CLI, Prozessabbruch und volle Volumes. Die Messwerte, Mountoptionen und Reproduktionsschritte stehen im [Repository-Audit](repository-assessment.md). Der erfolgreiche Flush betrifft das Verhalten des getesteten Servers. Ein Nachweis für nichtflüchtige Speicherung nach Stromverlust, reale NAS-Firmware und ein nativer Windows-Arbeitskopiepfad stehen aus. Eviction bleibt ein Planungsbefehl. Die v3-Planung prüft die Basisrevision vollständig. Ein Destruktivpfad erfordert zusätzlich dauerhaft gespeicherte Eviction-Schritte, belegte Backend-Durabilität und eine rennsichere Prüfung des unveränderten lokalen Objekts unmittelbar vor dem Entfernen.
