# Interface tests for the Rust implementation (CLI core via the Nu plugin).
#
# Run from the repo root after `cargo build -p ws-nu -p ws-cli`:
#   nu --no-config-file --plugins target/debug/nu_plugin_ws tests/rust_interfaces.nu
# (The explicit ../nu/ws path avoids resolving `ws` to the legacy ./ws module.)

use std/assert
use fixture.nu isolated
use ../nu/ws

def rejects [message: string, action: closure] {
    let err = (
        try {
            do $action | ignore
            null
        } catch {|e|
            $e.msg
        }
    )
    assert ($err != null and ($err | str contains $message)) $"expected '($message)', got '($err)'"
}

def error-code [action: closure] {
    try {
        do $action | ignore
        null
    } catch {|e|
        $e.details.code? | default $e.code? | default $e.msg
    }
}

def main [] {
    # Freshly built binaries (for `ws --version` / rex delegation below).
    let debug_bin = ($env.FILE_PWD | path dirname | path join target debug)
    isolated 'rust interfaces' {
        let root = ($env.HOME | path dirname)
        let group = ($root | path join group)
        mkdir $group
        mkdir ($env.WS_CONFIG | path dirname)
        ((['[groups]' $"g = \"($group)\"" $"h = \"($root | path join other)\""] | str join (char nl)) + (char nl)) | save --raw $env.WS_CONFIG

        # doctor sees a valid config
        let checks = (ws doctor)
        assert (($checks | where check == config | first | get ok) == true)
        # records keep struct declaration order (direct serializer)
        assert equal ($checks | columns) [check target ok message]

        # create + discovery + typed records (native datetime)
        let task = (ws create task --group g)
        assert equal $task.name task
        assert equal $task.group g
        assert equal ($task.modified | describe) datetime
        assert equal (ws info 'g/task' | get path) $task.path
        assert equal (ws path 'g/task') $task.path
        assert (($task.path | str ends-with 'group/task'))

        # git repo + contained worktree registered as owned child
        let repo = ($root | path join src)
        mkdir $repo
        ^git -C $repo init -q -b main | complete | ignore
        'content' | save ($repo | path join file.txt)
        '.env' | save ($repo | path join .worktreeinclude)
        'secret' | save ($repo | path join .env)
        ^git -C $repo add . | complete | ignore
        ^git -C $repo commit -qm init | complete | ignore

        let wt = (ws worktree add feat/x --repo $repo --parent 'g/task')
        assert equal $wt.kind worktree
        assert equal (open --raw ($wt.path | path join .env) | str trim) secret
        let children = (ws info 'g/task' | get children)
        assert equal ($children | length) 1
        assert equal ($children | first | get owned) true
        assert equal ($children | first | get kind) worktree

        # cd / exec see the per-call cwd; children expansion works
        ws cd 'g/task'
        assert equal (ws exec {|w| $w.name }) task
        assert equal (ws exec --children {|w| $w.name } | first) src
        assert equal ($env.PWD) $task.path

        # status rows are structured, with git data for the worktree child
        let rows = (ws status 'g/task')
        assert equal ($rows | length) 2
        assert equal ($rows | first | get role) self
        assert equal ($rows | skip 1 | first | get branch) feat/x

        # step out of the workspace before removing it
        cd ($root | path join case)

        # removal preview is a record of ordered effects, mutating nothing
        let preview = (ws rm 'g/task' --recursive --dry-run)
        assert equal ($preview.actions | get kind) ['remove_worktree' 'remove_dir']
        assert equal $preview.consumes_contents true
        assert ($task.path | path exists)

        # partial removal: refused stage returns the detach to
        # pending (uncertain stays null); labeled error carries the
        # structured details as help, and a retry detaches.
        let p2 = ($group | path join p2)
        mkdir $p2
        let c2 = ($p2 | path join c2)
        mkdir $c2
        ws child add $c2 --parent 'g/p2' --owned | ignore
        let locks = ($env.XDG_STATE_HOME | path join ws locks)
        if ($locks | path exists) { rm -rf $locks }
        touch $locks
        let partial_err = (
            try {
                ws child rm c2 --parent 'g/p2' --delete | ignore
                null
            } catch {|e| $e }
        )
        assert ($partial_err != null)
        assert (($partial_err.msg | str starts-with 'removal stopped:'))
        assert (($partial_err.msg | str contains 'completed:') and ($partial_err.msg | str contains 'pending:'))
        assert equal ($partial_err.details.code? | default '') partial
        assert (($partial_err.details.help? | default '' | str contains 'detach_child'))
        assert (not ($c2 | path exists))
        assert (($p2 | path join .ws.toml | path exists))
        rm -f $locks
        let retried = (ws child rm c2 --parent 'g/p2' --delete)
        assert equal $retried.deleted false
        assert (not (($p2 | path join .ws.toml | path exists)))
        ws rm 'g/p2' | ignore

        # ambiguous bare names and stable error codes
        let other = ($root | path join other)
        mkdir ($other | path join task)
        assert equal (error-code { ws info task }) ambiguous
        rejects 'ambiguous workspace' { ws info task }
        assert equal (error-code { ws info 'g/ghost' }) not_found

        # recursive removal: worktree then task; repo and branch survive
        let removed = (ws rm 'g/task' --recursive)
        assert equal $removed.removed true
        assert equal ($removed.removed_children | length) 1
        assert (($task.path | path exists) == false)
        assert ($repo | path join file.txt | path exists)
        let branches = (^git -C $repo branch --list feat/x | complete | get stdout)
        assert (($branches | str contains 'feat/x'))

        # module entry point: bare `ws` is nu module help, not CLI usage;
        # --version agrees with the binary; rex wrappers delegate to it
        let bare = (ws)
        assert (($bare | describe) starts-with 'string')
        assert ($bare | str contains 'doctor')
        assert (not ($bare | str contains 'USAGE:'))
        with-env {PATH: ($env.PATH | prepend $debug_bin | uniq)} {
            assert equal (ws --version) (^ws --version | str trim)
            assert equal (error-code { ws rex status }) io
            # Bare groups exist as commands (generated from the tree):
            # usage errors with the binary's message and code, not
            # parser extra-positional fall-through to `main`.
            assert equal (error-code { ws rex }) usage
            rejects 'usage: ws child add|rm ...' { ws child }
            rejects 'usage: ws worktree add|rm ...' { ws worktree }
            rejects 'usage: ws rex setup|status|unlink ...' { ws rex }
            # `ws help [topic]` mirrors the binary's help command, but
            # rendered natively for this shell's surface: no `--json`
            # (a CLI-only flag), and Nu-only `cd` resolves.
            assert ((ws help rex) | str contains 'rex setup')
            assert ((ws help rex setup) | str contains '--force')
            assert ((ws help child add) | str contains 'child add')
            assert (not ((ws help list) | str contains '--json'))
            assert ((ws help cd) | str contains 'cd')
            rejects 'unknown help topic: bogus' { ws help bogus }
            # The original regression, automated: group `--help`
            # parses and lists subcommands (typed leaves capture
            # their help text via `any`).
            assert ((ws rex --help) | str contains 'rex setup')
            assert ((ws child --help) | str contains 'child add')
            assert ((ws worktree --help) | str contains 'worktree add')
            let rex_setup_help: any = (ws rex setup --help)
            assert ($rex_setup_help | str contains '--force')
        }
    }
    print 'rust interfaces: ok'
}

main
