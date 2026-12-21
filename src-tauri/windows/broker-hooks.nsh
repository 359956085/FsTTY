; 安装流程由 installer.nsi 和 Rust 安装事务统一实现。
!ifdef FSTTY_NATIVE_DESKTOP
  !define FSTTY_BROKER_BINARY "${__FILEDIR__}\fstty-broker.exe"
!else
  !define FSTTY_BROKER_BINARY "${__FILEDIR__}\..\target\broker-package\fstty-broker.exe"
!endif
!include "${__FILEDIR__}\wizard-focus.nsh"
