# Each test group gets a fresh working directory, HOME, Git configuration and
# temp directory (including temp files created by subprocesses).
export def isolated [label: string, test: closure] {
    let root = mktemp -d | path expand
    try {
        let home = $root | path join home
        let cwd = $root | path join case
        let tmp = $root | path join tmp
        mkdir $home $cwd $tmp

        # HOME alone does not override GIT_DIR, GIT_INDEX_FILE, command-scope
        # configuration, template hooks, and other inherited Git overrides.
        hide-env ...($env | columns | where $it =~ '^GIT_')
        with-env {
            HOME: $home
            PATH: ($env.PATH | prepend ($nu.current-exe | path dirname) | uniq)
            TMPDIR: $tmp
            XDG_CONFIG_HOME: ($home | path join .config)
            XDG_STATE_HOME: ($home | path join state)
            XDG_CACHE_HOME: ($home | path join cache)
            XDG_DATA_HOME: ($home | path join data)
            WS_CONFIG: ($home | path join .config ws config.toml)
            GIT_CONFIG_NOSYSTEM: '1'
            GIT_CONFIG_GLOBAL: ($home | path join .gitconfig)
            GIT_TERMINAL_PROMPT: '0'
            GIT_AUTHOR_NAME: 'Test User'
            GIT_AUTHOR_EMAIL: 'test@example.com'
            GIT_COMMITTER_NAME: 'Test User'
            GIT_COMMITTER_EMAIL: 'test@example.com'
        } {
            cd $cwd
            do $test
        }
    } catch {|err|
        rm --recursive --force $root
        error make {
            msg: $"fixture failed: ($label)"
            inner: [$err.details]
        }
    }
    rm --recursive --force $root
}
