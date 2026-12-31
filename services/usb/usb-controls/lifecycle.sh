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
    unmount_ffs || failed=1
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

# Keep unwinding after a failed child. Never erase the export.
disable_one() {
    local failed=0
    if uses_responder "$1"; then
        end_responder || failed=1
    fi
    remove "$1" || failed=1
    return "$failed"
}

change() {
    local action capability added='' failed=0
    action=$1
    shift
    case $action in enable|disable) ;; *) return 1 ;; esac
    if [ "$action" = disable ] && ! responder_alive; then
        echo 'responder exited while bound' >&2
        failed=1
    fi
    disconnect || return 1
    for capability do
        if [ "$action" = disable ]; then
            disable_one "$capability" || failed=1
        else
            prepare "$capability" || { failed=1; break; }
            added="$capability $added"
            if uses_responder "$capability"; then
                begin_responder "$capability" || { failed=1; break; }
            fi
        fi
    done
    if [ "$action" = disable ]; then
        connect || failed=1
        return "$failed"
    fi
    if [ "$failed" = 0 ] && connect && responder_alive; then return 0; fi
    # A failed connect may already have bound the gadget. Unbind before
    # removing only the newly prepared functions, then restore the others.
    disconnect || return 1
    for capability in $added; do
        disable_one "$capability" || echo "rollback observed a nonzero status: $capability" >&2
    done
    connect || echo 'restore failed' >&2
    return 1
}

# A session owner provides a bounded operation, never a user command. Run
# it separately so failure (including `exit` in a probe) cannot skip teardown.
with_transfer() {
    local failed=0
    change enable mtp || return 1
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
    change disable mtp || failed=1
    return "$failed"
}
