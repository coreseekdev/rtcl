interp create child
                child eval { proc pp {} { return 1 } }
                child eval { rename pp qq }
                interp hide child qq
                interp expose child qq
                child eval { qq }
                interp delete child
