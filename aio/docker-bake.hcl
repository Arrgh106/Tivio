# Build definition of the All-in-One image. Use aio/build.sh, which runs this
# file from the repository root with the pins of versions.env as variables
# (the one place for versions); see aio/README.md.

variable "DB_IMAGE" {}
variable "AUTH_IMAGE" {}
variable "REST_IMAGE" {}
variable "STORAGE_IMAGE" {}
variable "IMGPROXY_IMAGE" {}
variable "FUNCTIONS_IMAGE" {}
variable "CADDY_IMAGE" {}
variable "S6_OVERLAY_VERSION" {}
variable "FS_XATTR_VERSION" {}
variable "FS_XATTR_SHA512" {}
variable "DBIP_COUNTRY_LITE" {}
variable "DBIP_COUNTRY_LITE_SHA256" {}
variable "TIVIO_GIT_COMMIT" {
  default = "unknown"
}

# Comma-separated image tags and platforms (empty: the builder's platform).
variable "AIO_TAGS" {
  default = "tivio:local"
}
variable "AIO_PLATFORMS" {
  default = ""
}

group "default" {
  targets = ["aio"]
}

# Tivio (the web UI and add-on server) from this checkout, with its own
# Dockerfile; the image copies its binary.
target "tivio" {
  context    = "services/tivio"
  dockerfile = "Dockerfile"
  platforms  = AIO_PLATFORMS == "" ? [] : split(",", AIO_PLATFORMS)
}

target "aio" {
  context    = "."
  dockerfile = "aio/Dockerfile"
  contexts = {
    tivio-server = "target:tivio"
  }
  args = {
    DB_IMAGE           = DB_IMAGE
    AUTH_IMAGE         = AUTH_IMAGE
    REST_IMAGE         = REST_IMAGE
    STORAGE_IMAGE      = STORAGE_IMAGE
    IMGPROXY_IMAGE     = IMGPROXY_IMAGE
    FUNCTIONS_IMAGE    = FUNCTIONS_IMAGE
    CADDY_IMAGE        = CADDY_IMAGE
    S6_OVERLAY_VERSION = S6_OVERLAY_VERSION
    FS_XATTR_VERSION   = FS_XATTR_VERSION
    FS_XATTR_SHA512    = FS_XATTR_SHA512
    DBIP_COUNTRY_LITE  = DBIP_COUNTRY_LITE
    DBIP_COUNTRY_LITE_SHA256 = DBIP_COUNTRY_LITE_SHA256
    TIVIO_GIT_COMMIT   = TIVIO_GIT_COMMIT
  }
  tags      = split(",", AIO_TAGS)
  platforms = AIO_PLATFORMS == "" ? [] : split(",", AIO_PLATFORMS)
}
