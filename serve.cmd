@echo off
rem Preview start (loopback only). Rust/Trunk live in E:\dev\rust
set RUSTUP_HOME=E:\dev\rust\rustup
set CARGO_HOME=E:\dev\rust\cargo
set CARGO_TARGET_DIR=E:\dev\rust\target
set TEMP=E:\dev\rust\tmp
set TMP=E:\dev\rust\tmp
set PATH=E:\dev\rust\cargo\bin;%PATH%
cd /d %~dp0
trunk serve --address 127.0.0.1 --port 8765
