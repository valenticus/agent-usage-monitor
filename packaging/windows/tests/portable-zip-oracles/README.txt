# F9.5c temporary external oracles (inert reference copies; NOT in the workspace, NOT in CI, NOT a dependency).
#
# 1. cd rust; set AUM_ZIP_CORPUS=<empty folder>; cargo test -p agent-usage-monitor-ui write_differential_corpus -- --ignored
#    (writes the 35 fixtures, a real-shaped package and 8000 deterministic mutants plus verdicts.tsv)
# 2. zip 9.9.0: the original scratch-crate source was removed after the F9.5a comparison.
#    Its experiment and limitations are preserved in docs/f9-5a-spike-results.md. Recreate an
#    external scratch crate from the recorded method before repeating this oracle; it is not CI.
# 3. .NET ZipArchive: powershell -NoProfile -File dotnet-oracle.ps1 -Dir <corpus folder>
#    and the same with pwsh (Windows PowerShell 5.1 = .NET Framework, pwsh 7 = modern .NET).
#
# Invariant: whatever the production reader accepts, every oracle must accept with identical content
# (0 content mismatches, 0 "only production accepts"). Oracle-only acceptance means the production reader is stricter.
