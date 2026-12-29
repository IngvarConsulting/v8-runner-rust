# Двойник 1С. Восстанавливаем позиционные параметры без eval и повторного запуска.
if [ "$1" = /@ ]; then
    [ "$#" = 2 ] || exit 96
    decoded=$(LC_ALL=C awk '
        NR != 1 || !sub(/^\357\273\277/, "") { exit 97 }
        {
            for (i = 1; i <= length; ++i) {
                c = substr($0, i, 1)
                if (c == "\"") {
                    if (quoted && substr($0, i+1, 1) == "\"") ++i
                    else { quoted = !quoted; continue }
                }
                printf "%s", (!quoted && c == " ") ? "\n" : c
            }
            if (quoted) exit 98
            print "\n."
        }
    ' < "$2") || exit 99
    set --
    while IFS= read -r argument; do set -- "$@" "$argument"; done <<V8_ARGS
${decoded%??}
V8_ARGS
fi
