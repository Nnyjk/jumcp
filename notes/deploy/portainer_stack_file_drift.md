# Portainer 栈记录与服务的镜像会漂移

## 现象

`ydgpt`（stack 113）在 Portainer 里记录的镜像停在 `ghcr.io/nnyjk/jumcp:0.0.1.009`（服务的标签
`com.docker.stack.image` 同样是 009），实际运行中的 `ydgpt_jumcp` 已经是 `0.0.1.010`。

## 根因

发版时走的是 Docker service API（`POST /api/endpoints/2/docker/services/{id}/update`，只改写
`Spec.TaskTemplate.ContainerSpec.Image`），没有 PUT 栈文件。而快照的栈文件读不回来：
`GET /api/stacks/113` 的 `StackFileContent` 为空（Portainer 2.19 对该栈不返回文件内容，
`/api/stacks/113/export` 已不存在），无法在改镜像的同时安全地回写栈文件。

## 后果

任何人在 Portainer 页面点 “Update the stack”，都会按记录的 009 重新部署，镜像被动回退。

## 规避

- 发版后用 `docker service inspect ydgpt_jumcp`（或 Portainer 的服务详情）核对容器镜像 digest，不要只看栈页面。
- 需要在页面上动这个栈之前，先确认记录中的镜像版本；要么先按 010+ 重建栈文件，要么不要点 “Update the stack”。
