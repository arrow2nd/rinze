// 試験用リスナーへの connect だけを行い、アプリケーションデータは送らない。
#include <arpa/inet.h>
#include <errno.h>
#include <pwd.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <unistd.h>

static int check(const struct sockaddr *address, socklen_t size, int allowed) {
    int fd = socket(address->sa_family, SOCK_STREAM, 0);
    if (fd == -1) {
        perror("socket");
        return 1;
    }
    int rc = connect(fd, address, size);
    int error = errno;
#ifdef __APPLE__
    if (allowed && rc == 0) {
        uid_t uid;
        gid_t gid;
        if (getpeereid(fd, &uid, &gid) || uid != geteuid()) {
            close(fd);
            fprintf(stderr, "接続相手の UID を確認できない\n");
            return 1;
        }
    }
#endif
    close(fd);
    if (allowed ? rc == 0 : rc == -1 && (error == EPERM || error == EACCES)) {
        return 0;
    }
    fprintf(stderr, "connect: %s\n", rc == 0 ? "許可を想定しない接続が成功した" : strerror(error));
    return 1;
}

static int check_unix(const char *home, const char *name, int allowed) {
    struct sockaddr_un addr = {.sun_family = AF_UNIX};
    int n = snprintf(addr.sun_path, sizeof(addr.sun_path), "%s/Library/Caches/rinze/%s", home, name);
    if (n < 0 || (size_t)n >= sizeof(addr.sun_path)) {
        return 1;
    }
    if (allowed) {
        // rinze-client と同様に、接続前のメタデータ参照も必要である。
        struct stat st;
        if (lstat(addr.sun_path, &st) || !S_ISSOCK(st.st_mode) || st.st_uid != geteuid()) {
            fprintf(stderr, "既定ソケットの所有者または種別を確認できない\n");
            return 1;
        }
    }
    return check((struct sockaddr *)&addr, sizeof(addr), allowed);
}

int main(int argc, char **argv) {
    struct passwd *user = getpwuid(getuid());
    if (argc != 2 || !user || strcmp(user->pw_name, "rinze-sandbox-test") != 0) {
        return 1;
    }
    char *end;
    long port = strtol(argv[1], &end, 10);
    if (*end || port < 1 || port > 65535) {
        return 1;
    }
    struct sockaddr_in tcp = {
        .sin_family = AF_INET,
        .sin_port = htons((unsigned short)port),
        .sin_addr.s_addr = htonl(INADDR_LOOPBACK),
    };
    return check_unix(user->pw_dir, "rinze.sock", 1)
        || check_unix(user->pw_dir, "neighbor.sock", 0)
        || check((struct sockaddr *)&tcp, sizeof(tcp), 0);
}
