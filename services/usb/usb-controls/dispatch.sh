# USB backends supply a fixed order and a silent owner_linked probe:
# 0 linked, 1 absent, anything else failed. Never report a partial list.
ordered_status() {
    local cap names=''
    for cap do
        if owner_linked "$cap"; then
            names="${names:+$names,}$cap"
        elif [ "$?" != 1 ]; then
            echo failed
            return 0
        fi
    done
    echo "ok ${names:-off}"
}

# Fixed owner hooks define capability policy, mutations and observed status.
# Hooks set plan/applied in this scope. Never evaluate a client command.
owner_dispatch() {
    local verb name plan=unchanged applied=yes
    reply=failed
    owner_ready || return 0
    reply=invalid
    case "$1" in
        status) reply=$(owner_status); return ;;
        'enable '*|'disable '*) verb=${1%% *}; name=${1#* } ;;
        *) return 0 ;;
    esac
    owner_known "$name" || return 0
    reply=failed
    owner_plan "$verb" "$name"
    case $plan in
        deny) return 0 ;;
        revoke) owner_revoke ;;
        change) owner_change "$verb" "$name" ;;
        unchanged) ;;
        *) exit 1 ;;
    esac
    [ "$applied" = yes ] || return 0
    reply=$(owner_status)
}
