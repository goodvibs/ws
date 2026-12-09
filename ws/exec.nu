# Directory change and workspace record normalization helpers for `ws cd` / `ws exec`.

use discover.nu
use resolve.nu

export def --env change-dir [dest: path] {
    cd $dest
}

export def normalize-workspace [item: any, cfg: record]: nothing -> record {
    let t = ($item | describe)
    if ($t | str starts-with 'record') and ('path' in $item) {
        if ('kind' in $item) and ('name' in $item) {
            $item
        } else {
            discover make-record $item.path $cfg
        }
    } else if $t == 'string' {
        let p = (resolve resolve-target $item $cfg --must-exist)
        discover make-record $p $cfg
    } else {
        error make { msg: $"unsupported workspace input type: ($t)" }
    }
}
