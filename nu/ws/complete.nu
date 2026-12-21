# Completion data comes from the plugin's ws-core-complete command.

export def complete-targets []: nothing -> list<string> {
    try { ws-core-complete targets } catch { [] }
}

export def complete-groups []: nothing -> list<string> {
    try { ws-core-complete groups } catch { [] }
}

export def complete-kinds []: nothing -> list<string> {
    try { ws-core-complete kinds } catch { [] }
}

export def complete-scan-groups []: nothing -> list<string> {
    try { ws-core-complete scan-groups } catch { [] }
}
