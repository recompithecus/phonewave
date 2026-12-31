# Both callers supply fixed backends. No path or backend selection here.
# Check every fallible step explicitly: callers may use `if change ...`.
responder=
responder_status=
responder_kind=

uses_responder() { [ "$1" = mtp ] || [ "$1" = ptp ]; }

begin_responder() {
    responder_kind=$1
    responder_status=
    mount_ffs && start_responder && await_ready
}

end_responder() {
    local failed=0
    stop_responder || failed=1
    [ -z "$responder" ] && unmount_ffs || return 2
    responder_kind=
    return "$failed"
}

responder_alive() {
    [ -z "$responder" ] || [ -e "/proc/$responder/exe" ]
}

await_ready() {
    local tries=100
    while responder_alive; do
        if endpoints_ready; then
            responder_alive && return 0
            return 1
        else
            [ "$?" = 1 ] || { echo 'unsafe responder readiness' >&2; return 1; }
        fi
        tries=$((tries - 1))
        [ "$tries" -gt 0 ] || { echo 'responder readiness timeout' >&2; return 1; }
        sleep 0.1
    done
    echo 'responder exited before readiness' >&2
    return 1
}

stop_responder() {
    local tries=50 forced=0
    [ -n "$responder" ] || return 0
    if responder_alive; then kill -TERM "$responder" 2>/dev/null || :; fi
    while responder_alive; do
        tries=$((tries - 1))
        if [ "$tries" = 0 ]; then
            kill -KILL "$responder" 2>/dev/null || :
            forced=1
        fi
        [ "$tries" -gt -20 ] || return 1
        sleep 0.1
    done
    responder_status=0
    wait "$responder" || responder_status=$?
    echo "responder pid=$responder status=$responder_status forced=$forced"
    responder=
    [ "$responder_status" = 0 ] && [ "$forced" = 0 ]
}

# 0 success, 1 rejected or failed with verified restoration, 2 unresolved.
# A reaped child's exit status is not evidence of a remaining mount or link.
restore() {
    local item rc result=$1 unresolved=0
    shift
    for item do
        if uses_responder "$item" && [ "$responder_kind" = "$item" ]; then
            rc=0
            end_responder || rc=$?
            if [ "$rc" = 2 ]; then unresolved=1; continue; fi
            if [ "$rc" = 1 ]; then result=1; fi
        fi
        remove "$item" || unresolved=1
    done
    [ "$unresolved" = 0 ] && base_ok || return 2
    for item do absent "$item" || return 2; done
    if connect && responder_alive; then return "$result"; fi
    # A failed bind (including host verification) may have written UDC.
    disconnect || echo 'could not verify unbind' >&2
    return 2
}

change() {
    local action=$1 capability added='' failed=0
    shift
    case $action in enable|disable) ;; *) return 1 ;; esac
    for capability do allowed "$capability" || return 1; done
    # Disconnect itself may make a healthy responder exit normally.
    if [ "$action" = disable ] && ! responder_alive; then failed=1; fi
    disconnect || return 2
    if [ "$action" = disable ]; then
        restore "$failed" "$@"
        return $?
    fi
    for capability do
        # Record ownership before prepare: it can leave a partial function.
        # Never unwind a pre-existing fixture on failed revalidation.
        if absent "$capability"; then added="$capability $added"; fi
        prepare "$capability" && present "$capability" || { failed=1; break; }
        if uses_responder "$capability"; then
            begin_responder "$capability" || { failed=1; break; }
        fi
    done
    if [ "$failed" = 0 ] && base_ok && connect && responder_alive; then return 0; fi
    disconnect || return 2
    restore 1 $added
}

# A session owner provides a bounded operation, never a user command. Run
# it separately so failure (including `exit` in a probe) cannot skip teardown.
with_transfer() {
    local failed=0
    change enable mtp || return $?
    (set -e; transfer_operation "$@") &
    local operation=$!
    while [ -e "/proc/$operation/exe" ]; do
        if ! responder_alive; then
            echo 'responder exited during operation' >&2
            kill -TERM "$operation" 2>/dev/null || :
            failed=1
            break
        fi
        sleep 0.1
    done
    wait "$operation" || failed=1
    change disable mtp || failed=$?
    return "$failed"
}
