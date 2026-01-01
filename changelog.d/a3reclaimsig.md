Local UID 租約在程序樹退出並等待 grace 後，核對部署內程序身分再傳送 SIGKILL；程序歸零後標記 processes_cleared，清理完成前保留租約。
