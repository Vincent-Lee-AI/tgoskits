#!/bin/sh

export HOME=/root
export USER=root
export HOSTNAME=starry
export TERM=xterm-256color
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
export PS1='${USER}@${HOSTNAME}:${PWD} # '

if [ -f /usr/bin/starry-run-case-tests ]; then
    export AXBUILD_GROUPED_AUTORUN_DONE=1
    sh /usr/bin/starry-run-case-tests
fi

if [ -x /test_runner.sh ]; then
    setsid /test_runner.sh </dev/null >/dev/console 2>&1 &
fi

cd "$HOME" || cd /
exec /bin/sh -l -i
