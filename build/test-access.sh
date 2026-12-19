#!/bin/sh
# Linux integration test. No physical desktop, LAN, or capture backend.
set -eu
if [ "${1:-}" != isolated ]; then
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target/access-test}"
    cargo build --locked -p mini-core -p mini-host -p mrctl
    export LAB_CLI="$CARGO_TARGET_DIR/debug/mrctl"
    exec unshare -Urn sh "$0" isolated
fi
test "$(id -u)" = 0
test "$(ip -o link | wc -l)" = 1
ip link set lo up
ip link add test0 type dummy
ip addr add 192.168.88.1/24 dev test0
ip link set test0 multicast on up
work=$(mktemp -d)
export XDG_DATA_HOME="$work/data" XDG_CONFIG_HOME="$work" XDG_STATE_HOME="$work" XDG_RUNTIME_DIR="$work" NO_AT_BRIDGE=1
export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export HOME="$work"
target="$CARGO_TARGET_DIR/debug"
cat > "$work/no-video.cpp" <<'CPP'
#include <unistd.h>
extern "C" {
int mini_init(const char*, int, unsigned) { usleep(900000); return -1; }
void mini_local() {} void mini_remote() {} void mini_ready() {} void mini_video_drops() {}
void mini_next() {} void mini_send() {} void mini_stop() {}
}
CPP
g++ -std=c++20 native/host_main.cpp native/linux_audio.cpp "$work/no-video.cpp" "$target/libmini_host.a" -lsqlite3 -ldl -lpthread -lm -o "$work/mini-host"
/usr/bin/python3 build/test-storage.py "$work/mini-host"
set -- -L "dependency=$target/deps"
for path in "$target"/build/*/*/out; do
    set -- "$@" -L "dependency=$path"
done
rustc --edition 2021 "$@" --extern mini_core="$target/libmini_core.rlib" -o "$work/check" - <<'RS'
use mini_core::{access::*,pairing::Signal};
use std::{net::TcpStream,io::{self,BufRead}};
fn main(){
    let mut lines=io::stdin().lock().lines();
    let keys=Keys::new().unwrap();
    let other=Keys::new().unwrap();
    let mut id=String::new();
    while let Some(Ok(cmd))=lines.next(){
        let (mode,code)=cmd.split_once(' ').unwrap();
        if mode=="other-key" {
            println!("{}",other.public);
            continue;
        }
        if mode=="scan" {
            let peers=mini_core::pairing::scan(47321,std::time::Duration::from_millis(1200)).unwrap();
            if let [peer]=&peers[..] {
                println!("{}|{}|{}",peer.idle,peer.index,peer.name.as_deref().unwrap_or(""));
            } else {
                println!("{} records",peers.len());
            }
            continue;
        }
        let s=TcpStream::connect("192.168.88.1:47321").unwrap();
        let ok=match mode{
            "password"=>password_login(s,code).is_ok(),
            "password-bind" | "code-bind" => {
                let credential=if mode=="password-bind"{Credential::Password(code)}else{Credential::Code(code)};
                match keys.request_trust(s, credential, "书房 水獭"){
                    Ok((_,Some(key)))=>{id=key;println!("trusted");}
                    Ok((_,None))=>println!("once"),
                    Err(_)=>println!("denied"),
                }
                continue;
            }
            "code"=>Signal::pair(s,code,false).is_ok(),
            "bind"=>keys.enroll(s,code,"WORK-PC").map(|(_,key)|id=key).is_ok(),
            "retry"=>keys.login(s,&id,true).is_ok(),
            "login"=>keys.login(s,&id,false).is_ok(),
            "other-login"=>other.login(s,&id,false).is_ok(),
            _=>panic!()
        };
        println!("{ok}");
    }
}
RS
xvfb-run -a /usr/bin/python3 build/test-login.py --worker
dbus-run-session -- xvfb-run -a /usr/bin/python3 build/test-access.py
xvfb-run -a /usr/bin/python3 build/test-direct.py
